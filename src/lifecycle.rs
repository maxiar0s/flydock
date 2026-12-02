use crate::registration::{Registration, validate_registration};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
#[cfg(not(windows))]
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_LOG_BYTES: usize = 64 * 1024;

/// Produces the `-c` value WildFly resolves relative to standalone/configuration.
pub fn standalone_config_argument(home: &Path, config: &Path) -> io::Result<PathBuf> {
    let home = fs::canonicalize(home)?;
    let config = fs::canonicalize(config)?;
    let configuration_directory = fs::canonicalize(home.join("standalone/configuration"))?;
    if config.parent() != Some(configuration_directory.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "standalone.xml must be located in WildFly's standalone/configuration directory",
        ));
    }
    config
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid standalone config path"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    Stopped,
    Running,
    Unknown,
}

impl LifecycleState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "Lanzador detenido",
            Self::Running => "Lanzador en ejecución",
            Self::Unknown => "Estado del lanzador desconocido",
        }
    }
}

#[derive(Debug)]
pub struct LogBuffer {
    max_bytes: usize,
    bytes: VecDeque<u8>,
}

impl LogBuffer {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            bytes: VecDeque::new(),
        }
    }

    pub fn push(&mut self, text: &str) {
        if self.max_bytes == 0 {
            return;
        }
        self.bytes.extend(text.as_bytes());
        while self.bytes.len() > self.max_bytes {
            self.bytes.pop_front();
        }
        while !self.bytes.is_empty() && std::str::from_utf8(self.bytes.make_contiguous()).is_err() {
            self.bytes.pop_front();
        }
    }

    pub fn as_string(&self) -> String {
        String::from_utf8_lossy(&self.bytes.iter().copied().collect::<Vec<_>>()).into_owned()
    }

    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }
}

/// Resolves the management listener from the selected XML and supported JAVA_OPTS properties.
/// Unknown expressions are rejected rather than assuming WildFly's default port.
pub fn management_port_from_config(xml: &str, java_opts: &[&str]) -> Result<u16, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut offset = None;
    let mut management_port = None;
    let mut socket_group_count = 0;
    let mut management_binding_count = 0;
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                let tag = element.name();
                if tag.as_ref() == b"socket-binding-group" {
                    socket_group_count += 1;
                    if socket_group_count > 1 {
                        return Err(
                            "No se puede establecer un único socket-binding-group activo.".into(),
                        );
                    }
                    offset = attribute(&element, b"port-offset", reader.decoder())?;
                } else if tag.as_ref() == b"socket-binding" {
                    let name = attribute(&element, b"name", reader.decoder())?;
                    if name.as_deref() == Some("management-http") {
                        management_binding_count += 1;
                        if management_binding_count > 1 {
                            return Err(
                                "No se puede establecer un único socket-binding management-http."
                                    .into(),
                            );
                        }
                        management_port = attribute(&element, b"port", reader.decoder())?;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(format!("No se pudo interpretar standalone.xml: {error}")),
        }
    }

    let offset = offset
        .ok_or_else(|| "No se pudo establecer el port-offset de administración.".to_owned())?;
    let management_port = management_port
        .ok_or_else(|| "No se encontró el socket-binding management-http.".to_owned())?;
    let offset = resolve_config_number(&offset, "jboss.socket.binding.port-offset", java_opts)?;
    let port = resolve_config_number(&management_port, "jboss.management.http.port", java_opts)?;
    let effective = port
        .checked_add(offset)
        .filter(|port| *port > 0)
        .ok_or_else(|| "El puerto efectivo de administración está fuera de rango.".to_owned())?;
    Ok(effective)
}

fn attribute(
    element: &BytesStart<'_>,
    key: &[u8],
    decoder: quick_xml::encoding::Decoder,
) -> Result<Option<String>, String> {
    for attribute in element.attributes() {
        let attribute = attribute.map_err(|error| format!("Atributo XML inválido: {error}"))?;
        if attribute.key.as_ref() == key {
            return attribute
                .decode_and_unescape_value(decoder)
                .map(|value| Some(value.into_owned()))
                .map_err(|error| format!("Valor XML inválido: {error}"));
        }
    }
    Ok(None)
}

fn resolve_config_number(value: &str, property: &str, java_opts: &[&str]) -> Result<u16, String> {
    if !(value.starts_with("${") && value.ends_with('}')) {
        return value
            .parse::<u16>()
            .map_err(|_| format!("El valor configurado para {property} no es numérico."));
    }

    let expression = value
        .strip_prefix("${")
        .and_then(|value| value.strip_suffix('}'))
        .ok_or_else(|| format!("La expresión configurada para {property} no es válida."))?;
    let (name, default) = expression.split_once(':').unwrap_or((expression, ""));
    if name != property {
        return Err(format!(
            "No se puede establecer el valor de {property}: expresión {value:?} no reconocida."
        ));
    }
    let mut override_value = None;
    for opts in java_opts {
        for token in opts.split_whitespace() {
            if let Some(value) = token.strip_prefix(&format!("-D{property}=")) {
                override_value = Some(value);
            }
        }
    }
    match override_value {
        Some(value) => value
            .parse::<u16>()
            .map_err(|_| format!("El valor {property} de JAVA_OPTS no es numérico.")),
        None => default
            .parse::<u16>()
            .map_err(|_| format!("No se pudo establecer un valor numérico para {property}.")),
    }
}

const MAX_COMMAND_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(test)]
mod temporary_output_cleanup_tests {
    use super::{
        TemporaryOutput, cleanup_temporary_outputs, combine_primary_and_cleanup,
        create_temporary_output_pair, release_command_output_handles, release_then_cleanup,
    };
    use std::io;
    use std::process::Stdio;

    #[test]
    fn cleanup_error_is_reported_without_masking_primary_error() {
        let directory = std::env::temp_dir().join(format!(
            "flydock-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let output = directory.join("output.tmp");
        std::fs::write(&output, b"fixture").unwrap();

        let primary = io::Error::new(io::ErrorKind::InvalidData, "primary failure");
        let error = cleanup_temporary_outputs(
            Err::<(), _>(primary),
            &[output.clone()],
            |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected cleanup denial")),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("primary failure"));
        assert!(error.to_string().contains("PermissionDenied"));
        assert!(error.to_string().contains("injected cleanup denial"));
        assert_eq!(std::fs::read(&output).unwrap(), b"fixture");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn terminate_failure_is_appended_without_masking_primary_failure() {
        let primary = io::Error::new(io::ErrorKind::TimedOut, "child exceeded deadline");
        let error = combine_primary_and_cleanup::<()>(
            Err(primary),
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected terminate denial")),
            "terminate and reap child",
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("child exceeded deadline"));
        assert!(error.to_string().contains("injected terminate denial"));
    }

    #[test]
    fn second_output_creation_failure_reports_first_file_cleanup_failure() {
        let directory = std::env::temp_dir().join(format!(
            "flydock-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let output = directory.join("first.tmp");
        let mut calls = 0;
        let result = create_temporary_output_pair(
            || {
                calls += 1;
                if calls == 1 {
                    let file = std::fs::File::create(&output)?;
                    Ok((TemporaryOutput(output.clone()), file))
                } else {
                    Err(io::Error::new(io::ErrorKind::AlreadyExists, "injected second create failure"))
                }
            },
            |path| {
                assert_eq!(path, output.as_path());
                assert!(output.exists(), "first temporary output was not created");
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected first cleanup failure"))
            },
        );

        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("second output creation unexpectedly succeeded"),
        };
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("injected second create failure"));
        assert!(error.to_string().contains("injected first cleanup failure"));
        assert_eq!(calls, 2);
        assert!(!output.exists(), "best-effort Drop cleanup did not run");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn output_handles_are_released_before_cleanup_runs() {
        let directory = std::env::temp_dir().join(format!(
            "flydock-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let output = directory.join("output.tmp");
        let handle = std::fs::File::create(&output).unwrap();
        let mut command = std::process::Command::new("unused-fixture-command");
        command.stdout(Stdio::from(handle));

        release_then_cleanup(
            Ok(()),
            || release_command_output_handles(&mut command),
            || std::fs::remove_file(&output),
        )
        .unwrap();
        assert!(!output.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cleanup_error_is_returned_when_there_is_no_primary_error() {
        let directory = std::env::temp_dir().join(format!(
            "flydock-cleanup-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let output = directory.join("output.tmp");
        std::fs::write(&output, b"fixture").unwrap();

        let error = cleanup_temporary_outputs(
            Ok::<(), io::Error>(()),
            &[output.clone()],
            |_| Err(io::Error::new(io::ErrorKind::PermissionDenied, "injected cleanup denial")),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("injected cleanup denial"));
        assert_eq!(std::fs::read(&output).unwrap(), b"fixture");
        std::fs::remove_dir_all(directory).unwrap();
    }
}

fn combine_primary_and_cleanup<T>(
    result: io::Result<T>,
    cleanup_result: io::Result<()>,
    context: &str,
) -> io::Result<T> {
    match (result, cleanup_result) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(value), Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(value),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup_error)) if cleanup_error.kind() == io::ErrorKind::NotFound => {
            Err(error)
        }
        (Err(error), Err(cleanup_error)) => Err(io::Error::new(
            error.kind(),
            format!("{error}; additionally failed to {context}: {cleanup_error:?}: {cleanup_error}"),
        )),
    }
}

fn cleanup_temporary_outputs<T>(
    result: io::Result<T>,
    paths: &[PathBuf],
    mut remove_file: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<T> {
    let mut cleanup_errors = Vec::new();
    for path in paths {
        if let Err(error) = remove_file(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            cleanup_errors.push(error);
        }
    }
    let cleanup_result = cleanup_errors.into_iter().reduce(|first, next| {
        io::Error::new(
            first.kind(),
            format!("{first}; additionally failed to remove temporary output: {next:?}: {next}"),
        )
    });
    combine_primary_and_cleanup(
        result,
        cleanup_result.map_or(Ok(()), Err),
        "remove temporary output",
    )
}

fn release_then_cleanup<T>(
    result: io::Result<T>,
    release_handles: impl FnOnce(),
    cleanup: impl FnOnce() -> io::Result<()>,
) -> io::Result<T> {
    release_handles();
    combine_primary_and_cleanup(result, cleanup(), "remove temporary output")
}

fn release_command_output_handles(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}

struct TemporaryOutput(PathBuf);

fn create_temporary_output_pair(
    mut create: impl FnMut() -> io::Result<(TemporaryOutput, File)>,
    mut remove_file: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<((TemporaryOutput, File), (TemporaryOutput, File))> {
    let first = create()?;
    match create() {
        Ok(second) => Ok((first, second)),
        Err(error) => {
            let (temporary, file) = first;
            drop(file);
            combine_primary_and_cleanup(
                Err(error),
                remove_file(&temporary.0),
                "remove first temporary output after second output creation failed",
            )
        }
    }
}

impl Drop for TemporaryOutput {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn create_temporary_output() -> io::Result<(TemporaryOutput, File)> {
    static NEXT_FILE_ID: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let id = NEXT_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "flydock-command-output-{}-{id}.tmp",
            std::process::id()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((TemporaryOutput(path), file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique command output file",
    ))
}

fn read_temporary_output(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut output = Vec::new();
    file.by_ref()
        .take(MAX_COMMAND_OUTPUT_BYTES + 1)
        .read_to_end(&mut output)?;
    if output.len() as u64 > MAX_COMMAND_OUTPUT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "child process output exceeded the capture limit",
        ));
    }
    Ok(output)
}

fn output_exceeds_capture_limit(paths: &[&Path]) -> io::Result<bool> {
    for path in paths {
        if fs::metadata(path)?.len() > MAX_COMMAND_OUTPUT_BYTES {
            return Ok(true);
        }
    }
    Ok(false)
}

fn terminate_and_reap(child: &mut Child) -> io::Result<()> {
    match child.kill() {
        Err(kill_error) => return match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) | Err(_) => Err(kill_error),
        },
        Ok(()) => {}
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "child process did not exit after termination request",
                ));
            }
            Err(error) => return Err(error),
        }
    }
}

fn cleanup_after_error(child: &mut Child, error: io::Error) -> io::Error {
    match terminate_and_reap(child) {
        Ok(()) => error,
        Err(cleanup_error) => io::Error::new(
            error.kind(),
            format!("{error}; additionally failed to terminate and reap child: {cleanup_error}"),
        ),
    }
}

/// Runs a direct child process and returns its captured output with a process-execution timeout.
///
/// Output is redirected to temporary files so full or inherited pipes cannot stall collection.
/// Each stream is checked against a 16 MiB threshold while the child runs and capped when read
/// back. The polling check is not a hard disk quota: a child can write additional bytes between
/// checks. On timeout, output overflow, or process-query failure, the retained child handle is
/// used to attempt termination and reaping of the direct child.
pub fn command_output_with_timeout(
    command: &mut Command,
    timeout: Duration,
) -> io::Result<std::process::Output> {
    let ((stdout_path, stdout_file), (stderr_path, stderr_file)) =
        create_temporary_output_pair(|| create_temporary_output(), |path| fs::remove_file(path))?;
    let output_paths = [stdout_path.0.clone(), stderr_path.0.clone()];
    let result = (|| {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .spawn()?;
        let deadline = Instant::now() + timeout;
        let status = loop {
            match output_exceeds_capture_limit(&[&stdout_path.0, &stderr_path.0]) {
                Ok(true) => {
                    return Err(cleanup_after_error(
                        &mut child,
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "child process output exceeded the capture limit",
                        ),
                    ));
                }
                Ok(false) => {}
                Err(error) => return Err(cleanup_after_error(&mut child, error)),
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(error) => return Err(cleanup_after_error(&mut child, error)),
            }
            if Instant::now() >= deadline {
                return Err(cleanup_after_error(
                    &mut child,
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "child process exceeded its execution deadline",
                    ),
                ));
            }
            thread::sleep(Duration::from_millis(10).min(timeout));
        };
        Ok(std::process::Output {
            status,
            stdout: read_temporary_output(&stdout_path.0)?,
            stderr: read_temporary_output(&stderr_path.0)?,
        })
    })();
    release_then_cleanup(
        result,
        || release_command_output_handles(command),
        || cleanup_temporary_outputs(Ok(()), &output_paths, |path| fs::remove_file(path)),
    )
}

pub fn management_port_available(port: u16) -> bool {
    #[cfg(windows)]
    {
        // netstat covers IPv4/IPv6 and loopback-only listeners; failed or malformed queries fail closed.
        let Ok(output) = command_output_with_timeout(
            Command::new("netstat.exe").args(["-ano", "-p", "tcp"]),
            Duration::from_secs(3),
        )
        else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let listing = String::from_utf8_lossy(&output.stdout);
        for line in listing.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields
                .first()
                .is_some_and(|protocol| protocol.eq_ignore_ascii_case("TCP"))
            {
                let Some(local_address) = fields.get(1) else {
                    return false;
                };
                if local_address
                    .rsplit_once(':')
                    .and_then(|(_, value)| value.parse::<u16>().ok())
                    == Some(port)
                {
                    return false;
                }
            }
        }
        return true;
    }
    #[cfg(not(windows))]
    {
        TcpListener::bind(("127.0.0.1", port)).is_ok()
            && TcpListener::bind(("0.0.0.0", port)).is_ok()
    }
}

pub struct LifecycleController {
    child: Option<Child>,
    logs: Arc<Mutex<LogBuffer>>,
    last_error: Option<String>,
}

impl Default for LifecycleController {
    fn default() -> Self {
        Self {
            child: None,
            logs: Arc::new(Mutex::new(LogBuffer::new(MAX_LOG_BYTES))),
            last_error: None,
        }
    }
}

impl LifecycleController {
    pub fn state(&mut self) -> LifecycleState {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                    LifecycleState::Stopped
                }
                Ok(None) => LifecycleState::Running,
                Err(error) => {
                    self.last_error = Some(format!(
                        "No se pudo consultar el estado del proceso WildFly: {error}"
                    ));
                    LifecycleState::Unknown
                }
            }
        } else {
            LifecycleState::Stopped
        }
    }

    pub fn logs(&self) -> String {
        self.logs
            .lock()
            .map(|logs| logs.as_string())
            .unwrap_or_default()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn start(&mut self, registration: &Registration) -> Result<(), String> {
        self.last_error = None;
        if self.state() != LifecycleState::Stopped {
            return Err("FlyDock no iniciará otro proceso mientras no pueda confirmar que el anterior terminó.".into());
        }
        validate_registration(registration).map_err(|error| error.to_string())?;
        let config = std::fs::read_to_string(&registration.standalone_config)
            .map_err(|error| format!("No se pudo leer standalone.xml: {error}"))?;
        let java_opts = [
            std::env::var("JAVA_OPTS").unwrap_or_default(),
            std::env::var("JAVA_OPTS_APPEND").unwrap_or_default(),
        ];
        let port = management_port_from_config(&config, &[&java_opts[0], &java_opts[1]])?;
        if !management_port_available(port) {
            let error = format!(
                "El puerto de administración efectivo {port} ya está ocupado o no se pudo comprobar; no se inició WildFly."
            );
            self.last_error = Some(error.clone());
            return Err(error);
        }
        let home = Path::new(&registration.wildfly_home);
        let executable = home.join("bin").join("standalone.bat");
        self.spawn_server(&executable, home, registration)
            .map_err(|error| {
                let message = format!("No se pudo iniciar WildFly: {error}");
                self.last_error = Some(message.clone());
                message
            })
    }

    #[cfg(windows)]
    fn spawn_server(
        &mut self,
        executable: &Path,
        home: &Path,
        registration: &Registration,
    ) -> io::Result<()> {
        let mut child = Command::new("cmd.exe")
            .arg("/D")
            .arg("/C")
            .arg(executable)
            .arg("-c")
            .arg(standalone_config_argument(
                home,
                Path::new(&registration.standalone_config),
            )?)
            .current_dir(home)
            .env("JAVA_HOME", &registration.java_home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let Some(stdout) = child.stdout.take() {
            stream_logs(stdout, Arc::clone(&self.logs), "");
        }
        if let Some(stderr) = child.stderr.take() {
            stream_logs(stderr, Arc::clone(&self.logs), "[stderr] ");
        }
        self.child = Some(child);
        Ok(())
    }

    #[cfg(not(windows))]
    fn spawn_server(
        &mut self,
        _executable: &Path,
        _home: &Path,
        _registration: &Registration,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "El ciclo de vida de WildFly está disponible solo en Windows.",
        ))
    }

    pub fn stop(&mut self) -> Result<(), String> {
        let message = "Detención graceful no disponible: FlyDock no puede verificar que el endpoint de administración pertenece al proceso iniciado.".to_owned();
        self.last_error = Some(message.clone());
        Err(message)
    }
}

fn stream_logs(
    mut reader: impl Read + Send + 'static,
    logs: Arc<Mutex<LogBuffer>>,
    prefix: &'static str,
) {
    thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    let text = String::from_utf8_lossy(&chunk[..count]);
                    if let Ok(mut logs) = logs.lock() {
                        logs.push(&format!("{prefix}{text}"));
                    }
                }
            }
        }
    });
}

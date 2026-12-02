use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MavenSettings {
    pub project_directory: String,
    pub maven_executable: String,
    pub server_identity: Option<String>,
    pub selected_war: String,
}

impl MavenSettings {
    pub fn is_associated_with_server(&self, server_identity: &str) -> bool {
        self.server_identity.as_deref() == Some(server_identity)
    }
}

#[derive(Debug)]
pub struct MavenError {
    message: String,
    containment_uncertain: bool,
}

impl MavenError {
    pub fn containment_uncertain(&self) -> bool {
        self.containment_uncertain
    }
}

impl std::fmt::Display for MavenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MavenError {}

fn invalid(message: impl Into<String>) -> MavenError {
    MavenError {
        message: message.into(),
        containment_uncertain: false,
    }
}

fn uncertain(message: impl Into<String>) -> MavenError {
    MavenError {
        message: message.into(),
        containment_uncertain: true,
    }
}

pub fn validate_war_file(project_directory: &Path, war_file: &Path) -> Result<PathBuf, MavenError> {
    let project = validate_project_directory(project_directory)?;
    let war = fs::canonicalize(war_file)
        .map_err(|error| invalid(format!("No se pudo acceder al archivo WAR seleccionado: {error}")))?;
    if !war.is_file() {
        return Err(invalid("El WAR seleccionado debe ser un archivo"));
    }
    if !war.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("war")) {
        return Err(invalid("El archivo seleccionado debe tener extensión .war"));
    }
    if !war.starts_with(&project) {
        return Err(invalid("El WAR seleccionado debe pertenecer al proyecto Maven asociado"));
    }
    Ok(war)
}

pub fn validate_project_directory(directory: &Path) -> Result<PathBuf, MavenError> {
    let canonical = fs::canonicalize(directory)
        .map_err(|error| invalid(format!("No se pudo acceder al proyecto Maven: {error}")))?;
    if !canonical.is_dir() {
        return Err(invalid("La ruta del proyecto Maven debe ser una carpeta"));
    }
    let pom = canonical.join("pom.xml");
    let content = fs::read_to_string(&pom)
        .map_err(|error| invalid(format!("No se pudo leer pom.xml: {error}")))?;
    let mut reader = quick_xml::Reader::from_str(&content);
    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut saw_project_root = false;
    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(element)) => {
                let name = element.name();
                if stack.is_empty() {
                    if saw_project_root {
                        return Err(invalid("pom.xml contiene más de un elemento raíz"));
                    }
                    if name.as_ref() != b"project" {
                        return Err(invalid("La raíz de pom.xml debe ser <project>"));
                    }
                    saw_project_root = true;
                }
                stack.push(name.as_ref().to_vec());
            }
            Ok(quick_xml::events::Event::Empty(element)) if stack.is_empty() => {
                if saw_project_root {
                    return Err(invalid("pom.xml contiene más de un elemento raíz"));
                }
                if element.name().as_ref() != b"project" {
                    return Err(invalid("La raíz de pom.xml debe ser <project>"));
                }
                saw_project_root = true;
            }
            Ok(quick_xml::events::Event::Empty(_)) => {}
            Ok(quick_xml::events::Event::End(element)) => {
                let Some(open_name) = stack.pop() else {
                    return Err(invalid("pom.xml contiene una etiqueta de cierre inesperada"));
                };
                if open_name.as_slice() != element.name().as_ref() {
                    return Err(invalid("pom.xml contiene etiquetas XML desbalanceadas"));
                }
            }
            Ok(quick_xml::events::Event::Text(text)) if stack.is_empty() => {
                if !text.as_ref().iter().all(|byte| matches!(*byte, b' ' | b'\t' | b'\r' | b'\n')) {
                    return Err(invalid("pom.xml contiene texto fuera del elemento raíz"));
                }
            }
            Ok(quick_xml::events::Event::CData(_)) if stack.is_empty() => {
                return Err(invalid("pom.xml contiene CDATA fuera del elemento raíz"));
            }
            Ok(quick_xml::events::Event::GeneralRef(_)) if stack.is_empty() => {
                return Err(invalid("pom.xml contiene una referencia fuera del elemento raíz"));
            }
            Ok(quick_xml::events::Event::Decl(_)) if saw_project_root => {
                return Err(invalid("La declaración XML debe aparecer antes del elemento raíz"));
            }
            Ok(quick_xml::events::Event::DocType(_)) if saw_project_root => {
                return Err(invalid("DOCTYPE debe aparecer antes del elemento raíz"));
            }
            Ok(quick_xml::events::Event::Eof) => {
                return if !saw_project_root {
                    Err(invalid("pom.xml no contiene un elemento <project>"))
                } else if !stack.is_empty() {
                    Err(invalid("pom.xml contiene elementos XML sin cerrar"))
                } else {
                    Ok(canonical)
                };
            }
            Ok(_) => {}
            Err(error) => return Err(invalid(format!("pom.xml no es XML válido: {error}"))),
        }
    }
}

pub struct MavenSettingsStore {
    path: PathBuf,
}

impl MavenSettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<MavenSettings>, MavenError> {
        let content = match fs::read_to_string(&self.path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(invalid(format!("No se pudo leer la asociación Maven: {error}"))),
        };
        serde_json::from_str(&content)
            .map(Some)
            .map_err(|error| invalid(format!("La asociación Maven guardada no es válida: {error}")))
    }

    pub fn save(&self, settings: &MavenSettings) -> Result<(), MavenError> {
        validate_project_directory(Path::new(&settings.project_directory))?;
        if !settings.selected_war.is_empty() {
            validate_war_file(Path::new(&settings.project_directory), Path::new(&settings.selected_war))?;
        }
        if settings.server_identity.as_deref().is_none_or(str::is_empty) {
            return Err(invalid("La asociación Maven debe vincularse explícitamente al servidor registrado"));
        }
        let parent = self.path.parent().ok_or_else(|| invalid("Ruta de asociación Maven inválida"))?;
        fs::create_dir_all(parent)
            .map_err(|error| invalid(format!("No se pudo crear la carpeta de datos: {error}")))?;
        let mut temporary = self.path.clone();
        temporary.set_extension(format!("{}.tmp", std::process::id()));
        let _cleanup = TemporaryFile(temporary.clone());
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)
            .map_err(|error| invalid(format!("No se pudo crear el archivo temporal de asociación: {error}")))?;
        let bytes = serde_json::to_vec_pretty(settings)
            .map_err(|error| invalid(format!("No se pudo serializar la asociación Maven: {error}")))?;
        file.write_all(&bytes).and_then(|()| file.sync_all())
            .map_err(|error| invalid(format!("No se pudo escribir la asociación Maven: {error}")))?;
        drop(file);
        fs::rename(&temporary, &self.path)
            .map_err(|error| invalid(format!("No se pudo guardar la asociación Maven: {error}")))?;
        Ok(())
    }
}

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn registered_server_identity(
    wildfly_home: &str,
    java_home: &str,
    standalone_config: &str,
) -> Result<String, MavenError> {
    let paths = [wildfly_home, java_home, standalone_config]
        .into_iter()
        .map(|path| {
            fs::canonicalize(path)
                .map(|canonical| canonical.to_string_lossy().into_owned())
                .map_err(|error| invalid(format!("No se pudo identificar la instalación registrada: {error}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    serde_json::to_string(&paths)
        .map(|serialized| format!("server-v1:{serialized}"))
        .map_err(|error| invalid(format!("No se pudo serializar la identidad del servidor: {error}")))
}

pub fn default_maven_store_path() -> Result<PathBuf, MavenError> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").or_else(|| std::env::var_os("LOCALAPPDATA"));
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME").or_else(|| {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share").into_os_string())
    });
    let base = base.ok_or_else(|| invalid("No se encontró una carpeta de datos de usuario"))?;
    Ok(PathBuf::from(base).join("FlyDock/maven.json"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildAction {
    Package,
    Clean,
}

impl BuildAction {
    pub fn argument(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Clean => "clean",
        }
    }
}

#[derive(Clone, Debug)]
pub enum MavenTool {
    Executable(PathBuf),
    Wrapper(PathBuf),
}

pub fn resolve_maven_tool(project: &Path, executable: &str) -> Result<MavenTool, MavenError> {
    let project = fs::canonicalize(project)
        .map_err(|error| invalid(format!("No se pudo acceder al proyecto Maven: {error}")))?;
    if !executable.trim().is_empty() {
        let path = fs::canonicalize(PathBuf::from(executable.trim())).map_err(|error| {
            invalid(format!("El ejecutable Maven no existe o no se puede acceder: {error}"))
        })?;
        if !path.is_file() {
            return Err(invalid(format!("El ejecutable Maven no es un archivo: {}", path.display())));
        }
        return Ok(MavenTool::Executable(path));
    }
    #[cfg(windows)]
    let wrapper = project.join("mvnw.cmd");
    #[cfg(not(windows))]
    let wrapper = project.join("mvnw");
    if wrapper.is_file() {
        fs::canonicalize(&wrapper)
            .map(MavenTool::Wrapper)
            .map_err(|error| invalid(format!("No se pudo acceder al Maven Wrapper: {error}")))
    } else {
        Err(invalid("Selecciona el ejecutable Maven o incluye el Maven Wrapper del proyecto"))
    }
}

#[derive(Debug)]
pub struct BuildResult {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub fn run_build(
    project: &Path,
    tool: &MavenTool,
    action: BuildAction,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<BuildResult, MavenError> {
    run_build_impl(project, tool, action, timeout, max_output_bytes, #[cfg(windows)] None)
}

#[cfg(windows)]
#[doc(hidden)]
pub fn run_build_with_job_observer<F>(
    project: &Path,
    tool: &MavenTool,
    action: BuildAction,
    timeout: Duration,
    max_output_bytes: usize,
    observer: F,
) -> Result<BuildResult, MavenError>
where
    F: FnOnce(MavenJobHandle) + Send + 'static,
{
    run_build_impl(project, tool, action, timeout, max_output_bytes, Some(Box::new(observer)))
}

fn run_build_impl(
    project: &Path,
    tool: &MavenTool,
    action: BuildAction,
    timeout: Duration,
    max_output_bytes: usize,
    #[cfg(windows)] observer: Option<Box<dyn FnOnce(MavenJobHandle) + Send>>,
) -> Result<BuildResult, MavenError> {
    let project = validate_project_directory(project)?;
    let (program, wrapper) = match tool {
        MavenTool::Executable(path) => (path.clone(), false),
        MavenTool::Wrapper(path) => (path.clone(), true),
    };
    let program = if program.is_absolute() {
        program
    } else {
        project.join(program)
    };
    let program = fs::canonicalize(&program)
        .map_err(|error| invalid(format!("No se pudo acceder al ejecutable Maven: {error}")))?;
    #[cfg(windows)]
    {
        run_windows_build(&project, &program, wrapper, action, timeout, max_output_bytes, observer)
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new(&program);
        command.arg(action.argument()).current_dir(project);
        let output = command_output_in_owned_process_group(&mut command, timeout)
            .map_err(|error| invalid(format!("No se pudo ejecutar Maven: {error}")))?;
        Ok(BuildResult {
            exit_code: output.status.code(),
            stdout: bounded_output(&output.stdout, max_output_bytes),
            stderr: bounded_output(&output.stderr, max_output_bytes),
        })
    }
}

#[cfg(windows)]
fn run_windows_build(
    project: &Path,
    program: &Path,
    wrapper: bool,
    action: BuildAction,
    timeout: Duration,
    max_output_bytes: usize,
    observer: Option<Box<dyn FnOnce(MavenJobHandle) + Send>>,
) -> Result<BuildResult, MavenError> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    const MAX_CAPTURE_BYTES: u64 = 16 * 1024 * 1024;
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("flydock-maven-{}-{id}", std::process::id()));
    let stdout_path = base.with_extension("stdout.tmp");
    let stderr_path = base.with_extension("stderr.tmp");
    let output_paths = vec![stdout_path.clone(), stderr_path.clone()];
    let _outputs = WindowsOutputFiles(output_paths.clone());
    let stdout_file = OpenOptions::new().write(true).create_new(true).open(&stdout_path)
        .map_err(|error| invalid(format!("No se pudo crear stdout temporal de Maven: {error}")))?;
    let stderr_file = OpenOptions::new().write(true).create_new(true).open(&stderr_path)
        .map_err(|error| invalid(format!("No se pudo crear stderr temporal de Maven: {error}")))?;
    let stdin_file = OpenOptions::new().read(true).open("NUL")
        .map_err(|error| invalid(format!("No se pudo abrir NUL para stdin de Maven: {error}")))?;
    for handle in [stdout_file.as_raw_handle(), stderr_file.as_raw_handle(), stdin_file.as_raw_handle()] {
        if unsafe { SetHandleInformation(handle, 1, 1) } == 0 {
            return Err(invalid(format!("No se pudieron preparar los handles de salida Maven: {}", io::Error::last_os_error())));
        }
    }

    let job = OwnedWindowsHandle(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
    if job.is_null() {
        return Err(invalid(format!("No se pudo crear el Job Object Maven: {}", io::Error::last_os_error())));
    }
    let mut limits = JobObjectExtendedLimitInformation::default();
    limits.basic_limit_information.limit_flags = 0x0000_2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if unsafe {
        SetInformationJobObject(
            job.raw(),
            9, // JobObjectExtendedLimitInformation
            (&mut limits as *mut JobObjectExtendedLimitInformation).cast(),
            std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        )
    } == 0 {
        return Err(invalid(format!("No se pudo configurar el Job Object Maven: {}", io::Error::last_os_error())));
    }

    let (application, command_line) = windows_maven_command(program, wrapper, action);
    let current_directory = wide_null(windows_normalized_path(project).as_os_str());
    let mut startup = StartupInfoW::default();
    startup.cb = std::mem::size_of::<StartupInfoW>() as u32;
    startup.flags = STARTF_USESTDHANDLES;
    startup.stdin = stdin_file.as_raw_handle();
    startup.stdout = stdout_file.as_raw_handle();
    startup.stderr = stderr_file.as_raw_handle();
    let mut process_info = ProcessInformation::default();
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_ptr() as *mut u16,
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_SUSPENDED | CREATE_NO_WINDOW,
            std::ptr::null(),
            current_directory.as_ptr(),
            &startup,
            &mut process_info,
        )
    };
    drop(stdout_file);
    drop(stderr_file);
    drop(stdin_file);
    if created == 0 {
        return Err(invalid(format!("No se pudo crear el proceso Maven suspendido: {}", io::Error::last_os_error())));
    }
    let process = OwnedWindowsHandle(process_info.process);
    let thread = OwnedWindowsHandle(process_info.thread);

    if unsafe { AssignProcessToJobObject(job.raw(), process.raw()) } == 0 {
        let cause = io::Error::last_os_error();
        return match terminate_suspended_process(process) {
            Ok(()) => Err(invalid(format!("No se pudo asignar Maven al Job Object; el lanzador suspendido fue terminado: {cause}"))),
            Err((process, cleanup)) => {
                retain_process_and_retry_termination(process, output_paths.clone());
                Err(uncertain(format!("No se pudo asignar Maven al Job Object ni confirmar la terminación del lanzador suspendido: {cause}; {cleanup}")))
            }
        };
    }
    let mut in_job = 0;
    if unsafe { IsProcessInJob(process.raw(), job.raw(), &mut in_job) } == 0 || in_job == 0 {
        let cause = io::Error::last_os_error();
        return stop_job_result(job, format!("No se pudo verificar la membresía de Maven en su Job Object: {cause}"), &output_paths);
    }
    if let Some(observer) = observer {
        const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
        let current_process = (-1_isize) as *mut std::ffi::c_void;
        let mut duplicate = std::ptr::null_mut();
        if unsafe { DuplicateHandle(current_process, job.raw(), current_process, &mut duplicate, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
            return stop_job_result(job, format!("No se pudo duplicar el Job Object para la observación de prueba: {}", io::Error::last_os_error()), &output_paths);
        }
        observer(MavenJobHandle(OwnedWindowsHandle(duplicate)));
    }
    let resume_count = unsafe { ResumeThread(thread.raw()) };
    if resume_count != 1 {
        let cause = if resume_count == u32::MAX {
            io::Error::last_os_error().to_string()
        } else {
            format!("ResumeThread devolvió un contador de suspensión inesperado: {resume_count}")
        };
        return stop_job_result(job, format!("No se pudo reanudar de forma segura Maven: {cause}"), &output_paths);
    }

    let deadline = Instant::now() + timeout;
    loop {
        let output_exceeded = match fs::metadata(&stdout_path).and_then(|stdout| {
            fs::metadata(&stderr_path).map(|stderr| stdout.len() > MAX_CAPTURE_BYTES || stderr.len() > MAX_CAPTURE_BYTES)
        }) {
            Ok(value) => value,
            Err(error) => return stop_job_result(job, format!("No se pudo consultar la salida Maven: {error}"), &output_paths),
        };
        if output_exceeded {
            return stop_job_result(job, "Maven excedió el límite de captura de 16 MiB por stream".into(), &output_paths);
        }

        let process_status = unsafe { WaitForSingleObject(process.raw(), 0) };
        if process_status == 0 {
            let mut exit_code = 259;
            if unsafe { GetExitCodeProcess(process.raw(), &mut exit_code) } == 0 {
                return stop_job_result(job, format!("No se pudo consultar el código de salida Maven: {}", io::Error::last_os_error()), &output_paths);
            }
            match wait_for_job_completion(job.raw(), Duration::from_secs(5)) {
                Ok(()) => {
                    let stdout = read_windows_output(&stdout_path).map_err(|error| invalid(format!("No se pudo leer stdout Maven: {error}")))?;
                    let stderr = read_windows_output(&stderr_path).map_err(|error| invalid(format!("No se pudo leer stderr Maven: {error}")))?;
                    return Ok(BuildResult {
                        exit_code: Some(exit_code as i32),
                        stdout: bounded_output(&stdout, max_output_bytes),
                        stderr: bounded_output(&stderr, max_output_bytes),
                    });
                }
                Err(error) => return stop_job_result(job, format!("El lanzador Maven terminó con código {exit_code}, pero no se pudo confirmar el fin de su Job Object: {error}"), &output_paths),
            }
        }
        if process_status == u32::MAX {
            return stop_job_result(job, format!("No se pudo consultar el proceso Maven: {}", io::Error::last_os_error()), &output_paths);
        }
        if Instant::now() >= deadline {
            return stop_job_result(job, "Maven excedió el tiempo límite de ejecución".into(), &output_paths);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn stop_job_result(job: OwnedWindowsHandle, reason: String, output_paths: &[PathBuf]) -> Result<BuildResult, MavenError> {
    if terminate_and_confirm_job(&job) {
        Err(invalid(format!("{reason}; el Job Object y todos sus procesos terminaron")))
    } else {
        retain_job_and_retry_termination(job, output_paths.to_vec());
        Err(uncertain(format!("{reason}; no se pudo confirmar la terminación del Job Object Maven; nuevas acciones Maven quedan bloqueadas")))
    }
}

#[cfg(windows)]
fn active_job_processes(job: *mut std::ffi::c_void) -> Option<u32> {
    let mut info = JobObjectBasicAccountingInformation::default();
    let okay = unsafe {
        QueryInformationJobObject(
            job,
            1, // JobObjectBasicAccountingInformation
            (&mut info as *mut JobObjectBasicAccountingInformation).cast(),
            std::mem::size_of::<JobObjectBasicAccountingInformation>() as u32,
            std::ptr::null_mut(),
        )
    };
    (okay != 0).then_some(info.active_processes)
}

#[cfg(windows)]
#[repr(C)]
struct JobObjectBasicProcessIdList {
    assigned_processes: u32,
    process_ids_in_list: u32,
    process_ids: [usize; 1],
}

#[cfg(windows)]
fn job_process_ids(job: *mut std::ffi::c_void) -> Result<Vec<u32>, String> {
    const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
    const MAX_TRACKED_PROCESSES: usize = 16_384;
    let mut capacity = 64_usize;
    loop {
        if capacity > MAX_TRACKED_PROCESSES {
            return Err(format!("el Job Object excedió el límite seguro de enumeración de {MAX_TRACKED_PROCESSES} procesos"));
        }
        let words = capacity.checked_add(2).ok_or_else(|| "desbordamiento del buffer de procesos del Job Object".to_string())?;
        let mut storage = vec![0_usize; words];
        let size = std::mem::size_of::<JobObjectBasicProcessIdList>()
            .checked_add((capacity - 1) * std::mem::size_of::<usize>())
            .ok_or_else(|| "desbordamiento del tamaño de la lista de procesos del Job Object".to_string())?;
        let okay = unsafe {
            QueryInformationJobObject(
                job,
                JOB_OBJECT_BASIC_PROCESS_ID_LIST,
                storage.as_mut_ptr().cast(),
                size as u32,
                std::ptr::null_mut(),
            )
        };
        let info = unsafe { &*(storage.as_ptr().cast::<JobObjectBasicProcessIdList>()) };
        if okay == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(234) { // ERROR_MORE_DATA
                capacity = capacity.max(info.assigned_processes as usize).saturating_mul(2);
                continue;
            }
            return Err(format!("QueryInformationJobObject(JobObjectBasicProcessIdList) falló: {error}"));
        }
        let count = info.process_ids_in_list as usize;
        if count > capacity {
            capacity = count;
            continue;
        }
        let mut ids = Vec::with_capacity(count);
        for index in 0..count {
            let id = unsafe { std::ptr::addr_of!(info.process_ids).cast::<usize>().add(index).read() };
            let id = u32::try_from(id).map_err(|_| format!("PID de Job Object fuera de rango: {id}"))?;
            ids.push(id);
        }
        return Ok(ids);
    }
}

#[cfg(windows)]
fn wait_for_job_completion(job: *mut std::ffi::c_void, timeout: Duration) -> Result<(), String> {
    let mut observed = Vec::new();
    wait_for_job_completion_with_observed(job, timeout, &mut observed)
}

#[cfg(windows)]
fn retain_current_job_members(job: *mut std::ffi::c_void) -> Result<Vec<(u32, OwnedWindowsHandle)>, String> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let process_ids = job_process_ids(job)?;
    let mut observed = Vec::with_capacity(process_ids.len());
    for process_id in process_ids {
        let process = OwnedWindowsHandle(unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) });
        if process.is_null() {
            let open_error = io::Error::last_os_error();
            if !job_process_ids(job)?.contains(&process_id) {
                continue;
            }
            return Err(format!("no se pudo retener el handle del proceso {process_id} antes de terminar el Job Object: {open_error}"));
        }
        let mut in_job = 0;
        if unsafe { IsProcessInJob(process.raw(), job, &mut in_job) } == 0 {
            return Err(format!("no se pudo verificar la identidad del proceso {process_id} antes de terminar el Job Object: {}", io::Error::last_os_error()));
        }
        if in_job == 0 {
            if !job_process_ids(job)?.contains(&process_id) {
                continue;
            }
            return Err(format!("el PID {process_id} enumerado antes de terminar no pertenece al handle retenido"));
        }
        observed.push((process_id, process));
    }
    Ok(observed)
}

#[cfg(windows)]
fn wait_for_job_completion_with_observed(
    job: *mut std::ffi::c_void,
    timeout: Duration,
    observed: &mut Vec<(u32, OwnedWindowsHandle)>,
) -> Result<(), String> {
    use std::time::Instant;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    let deadline = Instant::now() + timeout;

    loop {
        let process_ids = job_process_ids(job)?;
        for process_id in &process_ids {
            if let Some(index) = observed.iter().position(|(id, _)| id == process_id) {
                match unsafe { WaitForSingleObject(observed[index].1.raw(), 0) } {
                    WAIT_TIMEOUT => continue,
                    WAIT_OBJECT_0 => { observed.swap_remove(index); }
                    _ => return Err(format!("no se pudo observar la terminación del proceso del Job Object {process_id}: {}", io::Error::last_os_error())),
                }
            }

            let process = OwnedWindowsHandle(unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, *process_id) });
            if process.is_null() {
                let open_error = io::Error::last_os_error();
                if !job_process_ids(job)?.contains(process_id) {
                    continue; // El PID dejó el Job Object mientras se abría: el miembro original ya terminó.
                }
                return Err(format!("no se pudo retener un handle para el proceso {process_id} del Job Object: {open_error}"));
            }
            let mut in_job = 0;
            if unsafe { IsProcessInJob(process.raw(), job, &mut in_job) } == 0 {
                return Err(format!("no se pudo verificar la identidad del proceso {process_id} contra el Job Object: {}", io::Error::last_os_error()));
            }
            if in_job == 0 {
                if !job_process_ids(job)?.contains(process_id) {
                    continue; // El handle pudo abrir un PID reutilizado después de salir el miembro original.
                }
                return Err(format!("el PID {process_id} enumerado por el Job Object no pertenece al handle abierto"));
            }
            observed.push((*process_id, process));
        }

        let mut all_signaled = true;
        for (process_id, process) in observed.iter() {
            match unsafe { WaitForSingleObject(process.raw(), 0) } {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => all_signaled = false,
                _ => return Err(format!("no se pudo observar la terminación del proceso del Job Object {process_id}: {}", io::Error::last_os_error())),
            }
        }
        if process_ids.is_empty() && all_signaled {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let pending = observed.iter().filter(|(_, process)| unsafe { WaitForSingleObject(process.raw(), 0) } == WAIT_TIMEOUT).count();
            return Err(format!("agotó el tiempo de espera de terminación de procesos del Job Object; PIDs enumerados={}, handles sin señal={pending}", process_ids.len()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn terminate_and_confirm_job(job: &OwnedWindowsHandle) -> bool {
    let retained = retain_current_job_members(job.raw());
    unsafe { TerminateJobObject(job.raw(), 1); }
    let Ok(mut observed) = retained else { return false; };
    wait_for_job_completion_with_observed(job.raw(), Duration::from_secs(5), &mut observed).is_ok()
}

#[cfg(windows)]
fn retain_job_and_retry_termination(job: OwnedWindowsHandle, output_paths: Vec<PathBuf>) {
    let _ = std::thread::Builder::new().name("flydock-maven-job-reaper".into()).spawn(move || {
        loop {
            if terminate_and_confirm_job(&job) {
                drop(job);
                for path in output_paths {
                    while fs::remove_file(&path).is_err() && path.exists() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

#[cfg(windows)]
fn terminate_suspended_process(process: OwnedWindowsHandle) -> Result<(), (OwnedWindowsHandle, String)> {
    let terminated = unsafe { TerminateProcess(process.raw(), 1) } != 0;
    let wait = unsafe { WaitForSingleObject(process.raw(), 5_000) };
    if wait == 0 {
        Ok(())
    } else {
        let error = io::Error::last_os_error();
        let _ = terminated;
        Err((process, format!("no se confirmó la terminación del lanzador suspendido: {error}")))
    }
}

#[cfg(windows)]
fn retain_process_and_retry_termination(process: OwnedWindowsHandle, output_paths: Vec<PathBuf>) {
    let _ = std::thread::Builder::new().name("flydock-maven-process-reaper".into()).spawn(move || {
        loop {
            if unsafe { WaitForSingleObject(process.raw(), 100) } == 0 {
                drop(process);
                for path in output_paths {
                    while fs::remove_file(&path).is_err() && path.exists() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
                return;
            }
            unsafe { TerminateProcess(process.raw(), 1); }
        }
    });
}

#[cfg(windows)]
fn windows_maven_command(program: &Path, wrapper: bool, action: BuildAction) -> (Vec<u16>, Vec<u16>) {
    use std::os::windows::ffi::OsStrExt;
    let is_batch = program.extension().and_then(|value| value.to_str()).is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    let use_cmd = wrapper || is_batch;
    if use_cmd {
        let command_interpreter = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let application = wide_null(&command_interpreter);
        let mut line = quoted_windows_argument(&command_interpreter);
        line.extend(" /D /S /C \"\"".encode_utf16());
        let script = windows_normalized_path(program);
        line.extend(script.encode_wide());
        line.extend(format!("\" {}\"", action.argument()).encode_utf16());
        line.push(0);
        (application, line)
    } else {
        let application = wide_null(program.as_os_str());
        let mut line = quoted_windows_argument(program.as_os_str());
        line.push(u16::from(b' '));
        line.extend(quoted_windows_argument(std::ffi::OsStr::new(action.argument())));
        line.push(0);
        (application, line)
    }
}

#[cfg(windows)]
fn windows_normalized_path(path: &Path) -> std::ffi::OsString {
    let value = path.as_os_str().to_string_lossy();
    if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
        std::ffi::OsString::from(format!(r"\\{unc}"))
    } else if let Some(path) = value.strip_prefix(r"\\?\") {
        std::ffi::OsString::from(path)
    } else {
        path.as_os_str().to_owned()
    }
}

#[cfg(windows)]
fn wide_null(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn quoted_windows_argument(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut result = vec![u16::from(b'\"')];
    let mut slashes = 0;
    for unit in value.encode_wide() {
        if unit == u16::from(b'\\') {
            slashes += 1;
        } else if unit == u16::from(b'\"') {
            result.extend(std::iter::repeat_n(u16::from(b'\\'), slashes * 2 + 1));
            result.push(unit);
            slashes = 0;
        } else {
            result.extend(std::iter::repeat_n(u16::from(b'\\'), slashes));
            result.push(unit);
            slashes = 0;
        }
    }
    result.extend(std::iter::repeat_n(u16::from(b'\\'), slashes * 2));
    result.push(u16::from(b'\"'));
    result
}

#[cfg(windows)]
fn read_windows_output(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut output = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut output)?;
    if output.len() > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Maven output exceeded the capture limit"));
    }
    Ok(output)
}

#[cfg(windows)]
struct WindowsOutputFiles(Vec<PathBuf>);

#[cfg(windows)]
impl Drop for WindowsOutputFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct StartupInfoW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_count_chars: u32,
    y_count_chars: u32,
    fill_attribute: u32,
    flags: u32,
    show_window: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    stdin: *mut std::ffi::c_void,
    stdout: *mut std::ffi::c_void,
    stderr: *mut std::ffi::c_void,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ProcessInformation {
    process: *mut std::ffi::c_void,
    thread: *mut std::ffi::c_void,
    process_id: u32,
    thread_id: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobObjectBasicAccountingInformation {
    total_user_time: i64,
    total_kernel_time: i64,
    this_period_total_user_time: i64,
    this_period_total_kernel_time: i64,
    total_page_fault_count: u32,
    total_processes: u32,
    active_processes: u32,
    total_terminated_processes: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(windows)]
#[doc(hidden)]
pub struct MavenJobHandle(OwnedWindowsHandle);

#[cfg(windows)]
impl MavenJobHandle {
    /// Checks membership in this exact job for a caller-owned process handle.
    ///
    /// # Safety
    /// `process` must be a valid process handle for the duration of the call.
    pub unsafe fn contains_process_handle(&self, process: *mut std::ffi::c_void) -> io::Result<bool> {
        if process.is_null() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "process handle is null"));
        }
        let mut in_job = 0;
        if unsafe { IsProcessInJob(process, self.0.raw(), &mut in_job) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(in_job != 0)
    }

    pub fn active_processes(&self) -> io::Result<u32> {
        active_job_processes(self.0.raw()).ok_or_else(io::Error::last_os_error)
    }
}

#[cfg(windows)]
struct OwnedWindowsHandle(*mut std::ffi::c_void);

#[cfg(windows)]
impl OwnedWindowsHandle {
    fn raw(&self) -> *mut std::ffi::c_void { self.0 }
    fn is_null(&self) -> bool { self.0.is_null() }
}

#[cfg(windows)]
unsafe impl Send for OwnedWindowsHandle {}

#[cfg(windows)]
impl Drop for OwnedWindowsHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0); }
        }
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> *mut std::ffi::c_void;
    fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> *mut std::ffi::c_void;
    fn DuplicateHandle(source_process: *mut std::ffi::c_void, source: *mut std::ffi::c_void, target_process: *mut std::ffi::c_void, target: *mut *mut std::ffi::c_void, desired_access: u32, inherit: i32, options: u32) -> i32;
    fn SetInformationJobObject(job: *mut std::ffi::c_void, class: u32, info: *mut std::ffi::c_void, size: u32) -> i32;
    fn QueryInformationJobObject(job: *mut std::ffi::c_void, class: u32, info: *mut std::ffi::c_void, size: u32, returned: *mut u32) -> i32;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn IsProcessInJob(process: *mut std::ffi::c_void, job: *mut std::ffi::c_void, result: *mut i32) -> i32;
    fn CreateProcessW(application: *const u16, command_line: *mut u16, process_attributes: *const std::ffi::c_void, thread_attributes: *const std::ffi::c_void, inherit_handles: i32, flags: u32, environment: *const std::ffi::c_void, directory: *const u16, startup: *const StartupInfoW, info: *mut ProcessInformation) -> i32;
    fn ResumeThread(thread: *mut std::ffi::c_void) -> u32;
    fn TerminateJobObject(job: *mut std::ffi::c_void, exit_code: u32) -> i32;
    fn TerminateProcess(process: *mut std::ffi::c_void, exit_code: u32) -> i32;
    fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: *mut std::ffi::c_void, exit_code: *mut u32) -> i32;
    fn SetHandleInformation(object: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(not(windows))]
fn command_output_in_owned_process_group(
    command: &mut Command,
    timeout: Duration,
) -> io::Result<std::process::Output> {
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::Instant;

    const MAX_CAPTURE_BYTES: u64 = 16 * 1024 * 1024;
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("flydock-maven-{}-{id}", std::process::id()));
    let stdout_path = base.with_extension("stdout.tmp");
    let stderr_path = base.with_extension("stderr.tmp");
    let stdout_file = OpenOptions::new().write(true).create_new(true).open(&stdout_path)?;
    let stderr_file = match OpenOptions::new().write(true).create_new(true).open(&stderr_path) {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&stdout_path);
            return Err(error);
        }
    };
    let _cleanup = OutputFiles(vec![stdout_path.clone(), stderr_path.clone()]);
    command
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(stdout_file))
        .stderr(std::process::Stdio::from(stderr_file));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Err(error),
    };
    let group = child.id() as i32;
    let deadline = Instant::now() + timeout;
    loop {
        let exceeded = match fs::metadata(&stdout_path).and_then(|stdout| {
            fs::metadata(&stderr_path).map(|stderr| {
                stdout.len() > MAX_CAPTURE_BYTES || stderr.len() > MAX_CAPTURE_BYTES
            })
        }) {
            Ok(exceeded) => exceeded,
            Err(error) => {
                terminate_owned_group_and_reap(&mut child, group);
                return Err(error);
            }
        };
        let status = match child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                terminate_owned_group_and_reap(&mut child, group);
                return Err(error);
            }
        };
        if let Some(status) = status {
            if exceeded {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Maven output exceeded the 16 MiB capture limit"));
            }
            return Ok(std::process::Output {
                status,
                stdout: read_bounded_file(&stdout_path)?,
                stderr: read_bounded_file(&stderr_path)?,
            });
        }
        if exceeded || Instant::now() >= deadline {
            let cause = if exceeded {
                io::Error::new(io::ErrorKind::InvalidData, "Maven output exceeded the 16 MiB capture limit")
            } else {
                io::Error::new(io::ErrorKind::TimedOut, "Maven build exceeded its execution deadline")
            };
            terminate_owned_group_and_reap(&mut child, group);
            return Err(cause);
        }
        thread::sleep(Duration::from_millis(10).min(timeout));
    }
}

#[cfg(not(windows))]
fn terminate_owned_group_and_reap(child: &mut std::process::Child, group: i32) {
    let mut child_reaped = false;
    loop {
        let signal_result = unsafe { libc::killpg(group, libc::SIGKILL) };
        let group_gone = if signal_result == 0 {
            false
        } else {
            io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        };
        if !child_reaped {
            child_reaped = matches!(child.try_wait(), Ok(Some(_)));
        }
        if child_reaped && group_gone {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(windows))]
fn read_bounded_file(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut output = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut output)?;
    if output.len() > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Maven output exceeded the 16 MiB capture limit"));
    }
    Ok(output)
}

#[cfg(not(windows))]
struct OutputFiles(Vec<PathBuf>);

#[cfg(not(windows))]
impl Drop for OutputFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn bounded_output(bytes: &[u8], limit: usize) -> String {
    let start = bytes.len().saturating_sub(limit);
    let mut output = String::from_utf8_lossy(&bytes[start..]).into_owned();
    while output.len() > limit {
        let next_char = output.chars().next().map(char::len_utf8).unwrap_or(0);
        output.drain(..next_char);
    }
    output
}

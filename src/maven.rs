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


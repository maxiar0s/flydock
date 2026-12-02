use crate::maven::{MavenError, validate_war_file};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeploymentPlan {
    pub artifact: PathBuf,
    pub cli_commands: Vec<String>,
}

#[derive(Debug)]
pub struct DeploymentError(String);

impl fmt::Display for DeploymentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeploymentError {}

impl From<MavenError> for DeploymentError {
    fn from(error: MavenError) -> Self {
        Self(error.to_string())
    }
}

/// Validates the selected project WAR and creates an offline, target-independent CLI plan.
/// No CLI process is launched and no server connection is attempted.
pub fn plan_war_deployment(
    project_directory: &Path,
    war_file: &Path,
) -> Result<DeploymentPlan, DeploymentError> {
    let artifact = validate_war_file(project_directory, war_file)?;
    let filename = artifact
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| DeploymentError("El nombre de archivo WAR no es compatible con el CLI".into()))?;
    if !is_safe_filename(filename) {
        return Err(DeploymentError(
            "El nombre de archivo WAR contiene caracteres no admitidos para el comando CLI".into(),
        ));
    }

    let path = artifact.to_str().ok_or_else(|| {
        DeploymentError("La ruta del WAR no es compatible con el comando CLI".into())
    })?;
    let cli_path = path.replace('\\', "/");
    let cli_path = cli_path.strip_prefix("//?/UNC/").map_or_else(
        || cli_path.strip_prefix("//?/").unwrap_or(&cli_path),
        |unc_path| unc_path,
    );
    let cli_path = if path.starts_with("\\\\?\\UNC\\") {
        format!("//{cli_path}")
    } else {
        cli_path.to_owned()
    };
    if !is_safe_cli_path(&cli_path) {
        return Err(DeploymentError(
            "La ruta del WAR contiene caracteres no admitidos para el comando CLI".into(),
        ));
    }

    Ok(DeploymentPlan {
        artifact,
        cli_commands: vec![format!("deploy {cli_path}")],
    })
}

fn is_safe_filename(filename: &str) -> bool {
    filename
        .rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("war"))
        && filename.is_ascii()
        && filename
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn is_safe_cli_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive_colon = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/';
    path.is_ascii()
        && bytes.iter().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric()
                || matches!(*byte, b'/' | b'.' | b'_' | b'-')
                || (drive_colon && index == 1 && *byte == b':')
        })
}

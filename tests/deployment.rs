use flydock::deployment::plan_war_deployment;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flydock-deployment-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn project(&self) -> PathBuf {
        let project = self.0.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("pom.xml"), "<project/>").unwrap();
        project
    }

    fn war(&self, project: &PathBuf, name: &str) -> PathBuf {
        let target = project.join("target");
        fs::create_dir_all(&target).unwrap();
        let war = target.join(name);
        fs::write(&war, b"offline fixture, not a real archive").unwrap();
        war
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn selected_war_produces_a_target_independent_non_replacing_cli_plan() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let war = fixture.war(&project, "sample-app-1.0.war");

    let plan = plan_war_deployment(&project, &war).unwrap();

    let canonical_war = fs::canonicalize(&war).unwrap();
    let canonical_text = canonical_war.to_string_lossy().replace('\\', "/");
    let command_path = canonical_text.strip_prefix("//?/").unwrap_or(&canonical_text);
    assert_eq!(plan.artifact, canonical_war);
    assert_eq!(plan.cli_commands, vec![format!("deploy {command_path}")]);
    assert!(!plan.cli_commands[0].contains("--force"));
    assert!(!plan.cli_commands[0].contains("--server"));
}

#[test]
fn invalid_or_unsupported_artifacts_are_rejected_before_any_plan_is_returned() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let missing = project.join("target/missing.war");
    assert!(plan_war_deployment(&project, &missing).is_err());

    let outside = fixture.0.join("outside.war");
    fs::write(&outside, b"fixture").unwrap();
    assert!(plan_war_deployment(&project, &outside).is_err());

    let wrong_extension = fixture.war(&project, "application.ear");
    assert!(plan_war_deployment(&project, &wrong_extension).is_err());

    let unsafe_name = fixture.war(&project, "unsafe app.war");
    let error = plan_war_deployment(&project, &unsafe_name).unwrap_err();
    assert!(error.to_string().contains("nombre de archivo"));
}

#[test]
fn unsafe_parent_path_is_rejected_instead_of_emitting_shell_or_cli_quoting() {
    let fixture = Fixture::new();
    let project = fixture.0.join("project with spaces");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("pom.xml"), "<project/>").unwrap();
    let war = fixture.war(&project, "sample.war");

    let error = plan_war_deployment(&project, &war).unwrap_err();

    assert!(error.to_string().contains("ruta"));
}

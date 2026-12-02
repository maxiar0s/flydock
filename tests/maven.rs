use flydock::maven::{
    MavenSettings, MavenSettingsStore, registered_server_identity,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flydock-maven-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn project(&self) -> PathBuf {
        let project = self.0.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("pom.xml"), "<project><modelVersion>4.0.0</modelVersion></project>").unwrap();
        project
    }

    fn server_identity(&self, name: &str) -> String {
        let root = self.0.join(name);
        let wildfly = root.join("wildfly");
        let jdk = root.join("jdk");
        fs::create_dir_all(&wildfly).unwrap();
        fs::create_dir_all(&jdk).unwrap();
        let config = wildfly.join("standalone.xml");
        fs::write(&config, "<server/>").unwrap();
        registered_server_identity(
            wildfly.to_str().unwrap(),
            jdk.to_str().unwrap(),
            config.to_str().unwrap(),
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn validates_and_persists_only_a_project_with_pom_and_keeps_server_registration_file_separate() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let settings = MavenSettings {
        project_directory: project.to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some("server-A".into()),
        selected_war: String::new(),
    };
    let store = MavenSettingsStore::new(fixture.0.join("app-data/maven.json"));
    store.save(&settings).unwrap();
    assert_eq!(store.load().unwrap(), Some(settings.clone()));
    let updated = MavenSettings {
        maven_executable: "fixture-maven".into(),
        ..settings.clone()
    };
    store.save(&updated).unwrap();
    assert_eq!(store.load().unwrap(), Some(updated));
    assert!(store.path().is_file());
    assert!(!fixture.0.join("app-data/registrations.json").exists());

    let invalid = MavenSettings {
        project_directory: fixture.0.join("missing-project").to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some("server-A".into()),
        selected_war: String::new(),
    };
    let before = fs::read(store.path()).unwrap();
    assert!(store.save(&invalid).is_err());
    assert_eq!(fs::read(store.path()).unwrap(), before);
}


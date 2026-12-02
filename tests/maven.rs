use flydock::maven::{
    BuildAction, MavenSettings, MavenSettingsStore, MavenTool, registered_server_identity,
    resolve_maven_tool, run_build, validate_project_directory, validate_war_file,
};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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

#[cfg(unix)]
#[test]
fn package_and_clean_use_explicit_executable_and_capture_bounded_separate_output_and_status() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let project = fixture.project();
    let executable = fixture.0.join("fake-maven");
    fs::write(
        &executable,
        "#!/bin/sh\nprintf 'out:%s\\n' \"$1\"\nprintf 'err:%s\\n' \"$1\" >&2\n[ \"$1\" = package ] || exit 9\n",
    ).unwrap();
    let mut permissions = fs::metadata(&executable).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&executable, permissions).unwrap();
    let tool = MavenTool::Executable(executable);

    for action in [BuildAction::Package, BuildAction::Clean] {
        let result = run_build(&project, &tool, action, Duration::from_secs(2), 32).unwrap();
        assert!(result.stdout.len() <= 32);
        assert!(result.stderr.len() <= 32);
        assert!(result.stdout.contains(action.argument()));
        assert!(result.stderr.contains(action.argument()));
        assert_eq!(result.exit_code, if action == BuildAction::Package { Some(0) } else { Some(9) });
    }
}

#[cfg(windows)]
#[test]
fn package_and_clean_run_with_bounded_separate_output_and_exit_codes() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let executable = fixture.0.join("fake-maven.cmd");
    fs::write(
        &executable,
        "@echo off\r\necho out:%1\r\necho err:%1 1>&2\r\nif /I not \"%1\"==\"package\" exit /b 9\r\nexit /b 0\r\n",
    ).unwrap();
    let tool = MavenTool::Executable(executable);

    for action in [BuildAction::Package, BuildAction::Clean] {
        let result = run_build(&project, &tool, action, Duration::from_secs(2), 32).unwrap();
        assert!(result.stdout.len() <= 32);
        assert!(result.stderr.len() <= 32);
        assert!(result.stdout.contains(action.argument()));
        assert!(result.stderr.contains(action.argument()));
        assert_eq!(result.exit_code, if action == BuildAction::Package { Some(0) } else { Some(9) });
    }
}

#[test]
fn server_association_survives_reopen_and_does_not_match_a_changed_registration() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let server_a = fixture.server_identity("server-a");
    let server_b = fixture.server_identity("server-b");
    let store_path = fixture.0.join("app-data/maven.json");
    let settings = MavenSettings {
        project_directory: project.to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some(server_a.clone()),
        selected_war: String::new(),
    };
    MavenSettingsStore::new(&store_path).save(&settings).unwrap();
    let before = fs::read(&store_path).unwrap();

    let reopened = MavenSettingsStore::new(&store_path).load().unwrap().unwrap();
    assert_eq!(reopened, settings);
    assert!(reopened.is_associated_with_server(&server_a));
    assert!(!reopened.is_associated_with_server(&server_b));
    assert_eq!(fs::read(&store_path).unwrap(), before);
}

#[test]
fn legacy_global_settings_are_loaded_unchanged_and_require_explicit_reassociation() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let store = MavenSettingsStore::new(fixture.0.join("app-data/maven.json"));
    fs::create_dir_all(store.path().parent().unwrap()).unwrap();
    let legacy = serde_json::json!({
        "project_directory": project.to_string_lossy(),
        "maven_executable": "fixture-maven"
    });
    fs::write(store.path(), serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
    let before = fs::read(store.path()).unwrap();

    let loaded = store.load().unwrap().unwrap();
    assert_eq!(loaded.project_directory, project.to_string_lossy());
    assert_eq!(loaded.maven_executable, "fixture-maven");
    assert_eq!(loaded.server_identity, None);
    assert_eq!(loaded.selected_war, "");
    assert!(!loaded.is_associated_with_server("new-server-identity"));
    assert!(store.save(&loaded).is_err(), "legacy data must require an explicit server identity");
    assert_eq!(fs::read(store.path()).unwrap(), before);

    let current_server = fixture.server_identity("current-server");
    let mut reassociated = loaded.clone();
    reassociated.server_identity = Some(current_server.clone());
    store.save(&reassociated).unwrap();
    let reopened = MavenSettingsStore::new(store.path()).load().unwrap().unwrap();
    assert_eq!(reopened.project_directory, loaded.project_directory);
    assert_eq!(reopened.maven_executable, loaded.maven_executable);
    assert!(reopened.is_associated_with_server(&current_server));
}

#[test]
fn rejects_non_whitespace_after_pom_root_without_changing_saved_association() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let store = MavenSettingsStore::new(fixture.0.join("app-data/maven.json"));
    let settings = MavenSettings {
        project_directory: project.to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some("server-A".into()),
        selected_war: String::new(),
    };
    store.save(&settings).unwrap();
    let before = fs::read(store.path()).unwrap();

    fs::write(project.join("pom.xml"), "<project/>junk").unwrap();
    assert!(store.save(&settings).is_err());
    assert_eq!(fs::read(store.path()).unwrap(), before);
}

#[test]
fn rejects_malformed_pom_xml_before_any_maven_execution() {
    let fixture = Fixture::new();
    let project = fixture.project();
    fs::write(project.join("pom.xml"), "<project><build>").unwrap();
    assert!(validate_project_directory(&project).is_err());
}

#[test]
fn resolves_wrapper_paths_against_the_canonical_project_directory() {
    let fixture = Fixture::new();
    let project = fixture.project();
    #[cfg(windows)]
    let wrapper_name = "mvnw.cmd";
    #[cfg(not(windows))]
    let wrapper_name = "mvnw";
    fs::write(project.join(wrapper_name), "fixture").unwrap();
    let cwd = std::env::current_dir().unwrap();
    let relative_project = relative_path(&cwd, &project);
    let tool = resolve_maven_tool(&relative_project, "").unwrap();
    match tool {
        MavenTool::Wrapper(path) => {
            assert!(path.is_absolute(), "wrapper path must be absolute after resolution");
            assert_eq!(path, fs::canonicalize(project.join(wrapper_name)).unwrap());
        }
        MavenTool::Executable(_) => panic!("expected project Maven Wrapper"),
    }
}

#[cfg(unix)]
#[test]
fn timeout_terminates_fake_maven_descendants_before_allowing_another_build() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let project = fixture.project();
    let started = fixture.0.join("descendant-started");
    let marker = fixture.0.join("orphan-was-running");
    let executable = fixture.0.join("fake-maven");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\n(sleep 1; printf orphan > '{}') &\nprintf started > '{}'\nsleep 30\n",
            marker.display(), started.display()
        ),
    ).unwrap();
    let mut permissions = fs::metadata(&executable).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&executable, permissions).unwrap();
    let result = run_build(
        &project,
        &MavenTool::Executable(executable),
        BuildAction::Package,
        Duration::from_millis(250),
        32,
    );
    let start_deadline = std::time::Instant::now() + Duration::from_secs(1);
    while !started.exists() && std::time::Instant::now() < start_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(started.exists(), "fake descendant should start before timeout");
    std::thread::sleep(Duration::from_millis(1200));
    assert!(result.is_err(), "timed out Maven execution must be an error");
    assert!(!marker.exists(), "a descendant must not outlive the Maven action");
}

#[cfg(windows)]
#[test]
fn output_over_capture_limit_terminates_the_fake_process_job() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let executable = fixture.0.join("fake-large-output.cmd");
    fs::write(
        &executable,
        "@echo off\r\npowershell.exe -NoProfile -NonInteractive -Command \"$bytes = [byte[]]::new(1048576); $stream = [Console]::OpenStandardOutput(); for ($i = 0; $i -lt 20; $i++) { $stream.Write($bytes, 0, $bytes.Length) }; $stream.Flush(); Start-Sleep -Seconds 30\"\r\n",
    ).unwrap();
    let error = run_build(
        &project,
        &MavenTool::Executable(executable),
        BuildAction::Package,
        Duration::from_secs(10),
        64 * 1024,
    ).unwrap_err();
    assert!(error.to_string().contains("límite de captura"), "bounded output error should be explicit: {error}");
    assert!(!error.containment_uncertain(), "the job should be confirmed terminated before returning");
}

#[cfg(windows)]
#[test]
fn timeout_terminates_the_entire_fake_cmd_descendant_job_before_returning() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let started = fixture.0.join("descendant-started");
    let marker = fixture.0.join("orphan-was-running");
    let executable = fixture.0.join("fake-maven.cmd");
    fs::write(
        &executable,
        format!(
            "@echo off\r\nstart \"\" /B powershell.exe -NoProfile -Command \"Set-Content -LiteralPath '{}' -Value started; Start-Sleep -Milliseconds 4000; Set-Content -LiteralPath '{}' -Value orphan\"\r\nping 127.0.0.1 -n 30 > nul\r\n",
            started.display(), marker.display()
        ),
    ).unwrap();
    let result = run_build(
        &project,
        &MavenTool::Executable(executable),
        BuildAction::Package,
        Duration::from_secs(3),
        32,
    );
    assert!(started.exists(), "fixture descendant must start before timeout cleanup");
    let error = result.unwrap_err();
    assert!(error.to_string().contains("tiempo límite"), "timeout status must be reported: {error}");
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!marker.exists(), "descendant must be terminated with its owned Job Object");
}

#[cfg(windows)]
fn relative_path(from: &std::path::Path, to: &std::path::Path) -> PathBuf {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(left, right)| left == right).count();
    let mut path = PathBuf::new();
    for _ in common..from.len() {
        path.push("..");
    }
    for component in &to[common..] {
        path.push(component.as_os_str());
    }
    path
}

#[cfg(not(windows))]
fn relative_path(from: &std::path::Path, to: &std::path::Path) -> PathBuf {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(left, right)| left == right).count();
    let mut path = PathBuf::new();
    for _ in common..from.len() {
        path.push("..");
    }
    for component in &to[common..] {
        path.push(component.as_os_str());
    }
    path
}

#[test]
fn selected_war_is_validated_and_persisted_with_the_associated_project() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let war = project.join("target/app.WAR");
    fs::create_dir_all(war.parent().unwrap()).unwrap();
    fs::write(&war, b"fixture").unwrap();
    let canonical_war = validate_war_file(&project, &war).unwrap();
    assert_eq!(canonical_war, fs::canonicalize(&war).unwrap());

    let settings = MavenSettings {
        project_directory: project.to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some("server-A".into()),
        selected_war: canonical_war.to_string_lossy().into_owned(),
    };
    let store = MavenSettingsStore::new(fixture.0.join("app-data/maven.json"));
    store.save(&settings).unwrap();
    assert_eq!(store.load().unwrap(), Some(settings));
}

#[test]
fn rejects_missing_non_war_and_outside_project_selections_without_changing_saved_choice() {
    let fixture = Fixture::new();
    let project = fixture.project();
    let selected = project.join("target/selected.war");
    fs::create_dir_all(selected.parent().unwrap()).unwrap();
    fs::write(&selected, b"fixture").unwrap();
    let settings = MavenSettings {
        project_directory: project.to_string_lossy().into_owned(),
        maven_executable: String::new(),
        server_identity: Some("server-A".into()),
        selected_war: selected.to_string_lossy().into_owned(),
    };
    let store = MavenSettingsStore::new(fixture.0.join("app-data/maven.json"));
    store.save(&settings).unwrap();
    let before = fs::read(store.path()).unwrap();

    let missing = project.join("target/missing.war");
    assert!(validate_war_file(&project, &missing).is_err());
    let non_war = project.join("target/app.ear");
    fs::write(&non_war, b"fixture").unwrap();
    assert!(validate_war_file(&project, &non_war).is_err());
    let outside = fixture.0.join("outside.war");
    fs::write(&outside, b"fixture").unwrap();
    assert!(validate_war_file(&project, &outside).is_err());

    let invalid = MavenSettings { selected_war: missing.to_string_lossy().into_owned(), ..settings };
    assert!(store.save(&invalid).is_err());
    assert_eq!(fs::read(store.path()).unwrap(), before);
}

#[test]
fn rejects_a_project_without_pom_without_running_a_build() {
    let fixture = Fixture::new();
    let project = fixture.0.join("not-maven");
    fs::create_dir(&project).unwrap();
    let executable = fixture.0.join("must-not-run");
    assert!(run_build(
        &project,
        &MavenTool::Executable(executable),
        BuildAction::Package,
        Duration::from_millis(1),
        32,
    ).is_err());
}

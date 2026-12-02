use flydock::maven::{
    BuildAction, MavenSettings, MavenSettingsStore, MavenTool, registered_server_identity,
    resolve_maven_tool, run_build, validate_project_directory, validate_war_file,
};
#[cfg(windows)]
use flydock::maven::run_build_with_job_observer;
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
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -Command \"Set-Content -LiteralPath '{}' -Value $PID; Start-Sleep -Seconds 30; Set-Content -LiteralPath '{}' -Value orphan\"\r\n",
            started.display(), marker.display()
        ),
    ).unwrap();
    let (job_tx, job_rx) = std::sync::mpsc::sync_channel(1);
    let build = std::thread::spawn(move || {
        run_build_with_job_observer(
            &project,
            &MavenTool::Executable(executable),
            BuildAction::Package,
            Duration::from_secs(10),
            32,
            move |job| job_tx.send(job).expect("test must retain the exact Maven Job Object handle"),
        )
    });
    let job = job_rx.recv_timeout(Duration::from_secs(5)).expect("job handle must be duplicated before the fixture starts");

    const SYNCHRONIZE: u32 = 0x0010_0000;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const IMAGE_PATH_CAPACITY: usize = 32768;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> *mut std::ffi::c_void;
        fn QueryFullProcessImageNameW(handle: *mut std::ffi::c_void, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
        fn IsProcessInJob(process: *mut std::ffi::c_void, job: *mut std::ffi::c_void, result: *mut i32) -> i32;
    }
    let start_deadline = std::time::Instant::now() + Duration::from_secs(8);
    let descendant_pid = loop {
        match fs::read_to_string(&started) {
            Ok(pid) => break pid.trim().parse::<u32>().expect("fixture descendant must signal a valid process ID"),
            Err(_) if std::time::Instant::now() < start_deadline => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("fixture descendant must signal its process ID before timeout cleanup: {error}"),
        }
    };
    let process = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, descendant_pid) };
    assert!(!process.is_null(), "fixture descendant must be openable while it is running");
    let mut process = FixtureProcessHandle { handle: process, verified_fixture: false };
    assert_eq!(
        unsafe { WaitForSingleObject(process.handle, 0) },
        WAIT_TIMEOUT,
        "fixture descendant must still be running after signaling started and before timeout cleanup",
    );

    let mut image_path = vec![0_u16; IMAGE_PATH_CAPACITY];
    let mut image_path_len = image_path.len() as u32;
    assert_ne!(unsafe { QueryFullProcessImageNameW(process.handle, 0, image_path.as_mut_ptr(), &mut image_path_len) }, 0);
    let image_path = String::from_utf16_lossy(&image_path[..image_path_len as usize]);
    assert!(image_path.to_ascii_lowercase().ends_with("\\powershell.exe"), "PID must identify the fixture PowerShell descendant, got {image_path}");
    process.verified_fixture = true;
    let in_exact_job_before_timeout = unsafe { job.contains_process_handle(process.handle) }.expect("fixture process membership in the exact FlyDock job must be queryable before timeout");
    assert!(in_exact_job_before_timeout, "fixture descendant must belong to FlyDock's specific Job Object before timeout");
    let active_before_timeout = job.active_processes().expect("exact FlyDock Job Object accounting must be queryable before timeout");
    assert!(active_before_timeout > 0, "exact FlyDock Job Object must account for active fixture processes before timeout");
    let error = build.join().expect("Maven build thread must complete").unwrap_err();
    assert!(error.to_string().contains("tiempo límite"), "timeout status must be reported: {error}");
    assert!(error.to_string().contains("Job Object y todos sus procesos terminaron"), "Job Object should report zero active processes after cleanup: {error}");
    let active_after_timeout = job.active_processes().expect("retained exact job handle must report active process accounting after timeout");
    let in_exact_job_after_timeout = unsafe { job.contains_process_handle(process.handle) }.expect("retained fixture process handle must remain queryable against exact job after timeout");
    let mut in_any_job_after_timeout = 0;
    assert_ne!(unsafe { IsProcessInJob(process.handle, std::ptr::null_mut(), &mut in_any_job_after_timeout) }, 0, "fixture process membership in any job must be queryable after timeout");
    let wait = unsafe { WaitForSingleObject(process.handle, 0) };
    assert_eq!(wait, WAIT_OBJECT_0, "fixture descendant process must be signaled as terminated before return; exact job membership before={in_exact_job_before_timeout}, after={in_exact_job_after_timeout}, any-job after={}, active count before={active_before_timeout}, after={active_after_timeout}", in_any_job_after_timeout != 0);
    assert_eq!(active_after_timeout, 0, "the exact FlyDock Job Object must have no active processes after timeout");
    eprintln!("timeout job evidence: exact membership before={in_exact_job_before_timeout}, after={in_exact_job_after_timeout}; any-job after={}; active count before={active_before_timeout}, after={active_after_timeout}; process wait={wait}", in_any_job_after_timeout != 0);
    assert!(!marker.exists(), "descendant must not reach its post-timeout orphan marker");
}

#[cfg(windows)]
struct FixtureProcessHandle {
    handle: *mut std::ffi::c_void,
    verified_fixture: bool,
}

#[cfg(windows)]
impl Drop for FixtureProcessHandle {
    fn drop(&mut self) {
        const WAIT_TIMEOUT: u32 = 258;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn TerminateProcess(process: *mut std::ffi::c_void, exit_code: u32) -> i32;
            fn WaitForSingleObject(handle: *mut std::ffi::c_void, milliseconds: u32) -> u32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        if self.verified_fixture && unsafe { WaitForSingleObject(self.handle, 0) } == WAIT_TIMEOUT {
            let terminated = unsafe { TerminateProcess(self.handle, 1) } != 0;
            let wait = unsafe { WaitForSingleObject(self.handle, 5_000) };
            eprintln!("fixture child cleanup: TerminateProcess succeeded={terminated}, wait result={wait}");
        }
        let _ = unsafe { CloseHandle(self.handle) };
    }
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

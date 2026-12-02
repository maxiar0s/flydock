#![cfg(windows)]

use flydock::lifecycle::{LifecycleController, LifecycleState};
use flydock::registration::Registration;
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(20);

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> (Fixture, Registration, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "flydock-lifecycle-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::create_dir(&root);
    let wildfly = root.join("wildfly");
    let java = root.join("java");
    fs::create_dir_all(wildfly.join("bin")).unwrap();
    fs::create_dir_all(java.join("bin")).unwrap();
    fs::write(java.join("bin/java.exe"), b"fixture").unwrap();
    let config = wildfly.join("standalone.xml");
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    fs::write(
        &config,
        format!("<server><socket-binding-group port-offset=\"0\"><socket-binding name=\"management-http\" port=\"{port}\"/></socket-binding-group></server>"),
    )
    .unwrap();
    let registration = Registration {
        wildfly_home: wildfly.to_string_lossy().into_owned(),
        java_home: java.to_string_lossy().into_owned(),
        standalone_config: config.to_string_lossy().into_owned(),
    };
    (Fixture(root), registration, wildfly.join("bin/standalone.bat"))
}

fn encode_powershell(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        encoded.push(TABLE[((value >> 18) & 63) as usize] as char);
        encoded.push(TABLE[((value >> 12) & 63) as usize] as char);
        encoded.push(if chunk.len() > 1 { TABLE[((value >> 6) & 63) as usize] as char } else { '=' });
        encoded.push(if chunk.len() > 2 { TABLE[(value & 63) as usize] as char } else { '=' });
    }
    encoded
}

fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !predicate() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(predicate(), "timed out waiting for {what}");
}

#[test]
fn lifecycle_fixture_captures_launcher_logs_and_observes_child_exit() {
    let (_fixture, registration, batch) = fixture();
    let mut controller = LifecycleController::default();
    let script = encode_powershell(
        "Write-Output 'fixture-child-output'; Start-Sleep -Milliseconds 200; exit 0",
    );
    fs::write(
        &batch,
        format!(
            "@echo off\r\necho fixture-launcher-output\r\npowershell.exe -NoProfile -NonInteractive -EncodedCommand {script}\r\nexit /b %ERRORLEVEL%\r\n"
        ),
    )
    .unwrap();

    controller.start(&registration).unwrap();
    wait_until(
        || controller.logs().contains("fixture-launcher-output")
            && controller.logs().contains("fixture-child-output"),
        "launcher and child output",
    );
    wait_until(
        || controller.state() == LifecycleState::Stopped,
        "fixture launcher and child exit",
    );
}

#[test]
fn invalid_registration_fails_without_spawning_and_fast_fixture_failure_is_observed() {
    let (_fixture, registration, batch) = fixture();
    let mut controller = LifecycleController::default();
    let mut invalid = registration.clone();
    invalid.java_home = "Z:\\missing-fixture-jdk".into();
    assert!(controller.start(&invalid).is_err());
    assert_eq!(controller.state(), LifecycleState::Stopped);

    fs::write(
        &batch,
        "@echo off\r\necho fixture-failure-output 1>&2\r\nexit /b 7\r\n",
    )
    .unwrap();
    controller.start(&registration).unwrap();
    wait_until(
        || controller.state() == LifecycleState::Stopped,
        "failed fixture launcher exit",
    );
    wait_until(
        || controller.logs().contains("fixture-failure-output"),
        "failed fixture stderr output",
    );
}

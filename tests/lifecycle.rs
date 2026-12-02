use flydock::lifecycle::{
    LifecycleState, LogBuffer, command_output_with_timeout, management_port_available,
    management_port_from_config, standalone_config_argument,
};
use std::net::TcpListener;
#[cfg(windows)]
use std::process::Command;
use std::time::Duration;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_CONFIG_TEST: AtomicUsize = AtomicUsize::new(0);

#[test]
fn standalone_config_argument_is_relative_to_wildfly_configuration_directory() {
    let directory = std::env::temp_dir().join(format!(
        "flydock-config-argument-test-{}-{}",
        std::process::id(),
        NEXT_CONFIG_TEST.fetch_add(1, Ordering::Relaxed)
    ));
    let home = directory.join("wildfly");
    let config_dir = home.join("standalone/configuration");
    std::fs::create_dir_all(&config_dir).unwrap();
    let config = config_dir.join("standalone.xml");
    std::fs::write(&config, "<server/>").unwrap();

    assert_eq!(
        standalone_config_argument(&home, &config).unwrap(),
        std::path::Path::new("standalone.xml")
    );

    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn standalone_config_argument_rejects_an_unsupported_config_location() {
    let directory = std::env::temp_dir().join(format!(
        "flydock-config-argument-test-{}-{}",
        std::process::id(),
        NEXT_CONFIG_TEST.fetch_add(1, Ordering::Relaxed)
    ));
    let home = directory.join("wildfly");
    let config_dir = home.join("standalone/configuration");
    let unsupported_dir = home.join("custom");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&unsupported_dir).unwrap();
    let config = unsupported_dir.join("standalone.xml");
    std::fs::write(&config, "<server/>").unwrap();

    assert!(standalone_config_argument(&home, &config).is_err());

    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn log_buffer_keeps_only_the_newest_bounded_output() {
    let mut logs = LogBuffer::new(11);
    logs.push("first\n");
    logs.push("second\n");
    assert_eq!(logs.as_string(), "rst\nsecond\n");
    assert!(logs.byte_len() <= 11);
}

#[test]
fn occupied_management_port_is_reported_unavailable() {
    let listener = TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!management_port_available(port));
}

#[test]
fn free_management_port_is_reported_available() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    assert!(management_port_available(port));
}

#[test]
fn resolves_custom_management_port_and_socket_offset() {
    let xml = r#"<server><socket-binding-group port-offset="3"><socket-binding name="management-http" port="10001"/></socket-binding-group></server>"#;
    assert_eq!(management_port_from_config(xml, &[]).unwrap(), 10004);
}

#[test]
fn literal_management_port_is_not_overridden_by_java_opts() {
    let xml = r#"<server><socket-binding-group port-offset="0"><socket-binding name="management-http" port="10001"/></socket-binding-group></server>"#;
    assert_eq!(
        management_port_from_config(xml, &["-Djboss.management.http.port=10002"]).unwrap(),
        10001
    );
}

#[test]
fn final_matching_java_opt_wins_when_property_is_configured_as_expression() {
    let xml = r#"<server><socket-binding-group port-offset="0"><socket-binding name="management-http" port="${jboss.management.http.port:9990}"/></socket-binding-group></server>"#;
    assert_eq!(
        management_port_from_config(
            xml,
            &["-Djboss.management.http.port=10001 -Djboss.management.http.port=10002"]
        )
        .unwrap(),
        10002
    );
}

#[test]
fn resolves_management_port_property_override() {
    let xml = r#"<server><socket-binding-group port-offset="${jboss.socket.binding.port-offset:0}"><socket-binding name="management-http" port="${jboss.management.http.port:9990}"/></socket-binding-group></server>"#;
    assert_eq!(
        management_port_from_config(
            xml,
            &["-Djboss.management.http.port=10001 -Djboss.socket.binding.port-offset=5"]
        )
        .unwrap(),
        10006
    );
}

#[test]
fn unknown_management_port_expression_fails_closed() {
    let xml = r#"<server><socket-binding-group port-offset="${missing.offset}"><socket-binding name="management-http" port="${jboss.management.http.port:9990}"/></socket-binding-group></server>"#;
    assert!(management_port_from_config(xml, &[]).is_err());
}

#[test]
fn graceful_stop_fails_closed_when_process_ownership_cannot_be_proved() {
    let mut controller = flydock::lifecycle::LifecycleController::default();
    let error = controller.stop().unwrap_err();
    assert_eq!(
        error,
        "Detención graceful no disponible: FlyDock no puede verificar que el endpoint de administración pertenece al proceso iniciado."
    );
}

#[test]
fn graceful_stop_does_not_connect_to_an_unrelated_listener() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut controller = flydock::lifecycle::LifecycleController::default();

    assert!(controller.stop().is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "disabled stop must not connect to a listener that has not been attributed to FlyDock"
    );
}

#[cfg(windows)]
#[test]
fn command_output_with_timeout_captures_successful_child_output() {
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", "Write-Output fixture-output"]);

    let output = command_output_with_timeout(&mut command, Duration::from_secs(5)).unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "fixture-output");
    assert!(output.stderr.is_empty());
}

#[cfg(windows)]
#[test]
fn command_output_with_timeout_terminates_and_reaps_expired_child() {
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30"]);

    let error = command_output_with_timeout(&mut command, Duration::from_millis(100)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

#[test]
fn lifecycle_state_describes_only_the_tracked_launcher_process() {
    assert_eq!(LifecycleState::Stopped.label(), "Lanzador detenido");
    assert_eq!(LifecycleState::Running.label(), "Lanzador en ejecución");
    assert_eq!(LifecycleState::Unknown.label(), "Estado del lanzador desconocido");
}

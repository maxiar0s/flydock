#[path = "../src/main.rs"]
mod app;

use flydock::lifecycle::LifecycleState;
use std::time::Duration;

#[test]
fn wide_windows_use_two_columns_and_narrow_windows_stack_sections() {
    assert!(!app::uses_two_columns(320.0));
    assert!(!app::uses_two_columns(759.0));
    assert!(app::uses_two_columns(760.0));
    assert!(app::uses_two_columns(1280.0));
}

#[test]
fn server_log_auto_follow_can_be_disabled_for_manual_scrolling() {
    assert!(app::should_follow_server_logs(true));
    assert!(!app::should_follow_server_logs(false));
}

#[test]
fn live_output_is_repainted_periodically_until_launcher_is_confirmed_stopped() {
    assert_eq!(
        app::live_log_repaint_interval(LifecycleState::Running),
        Some(Duration::from_millis(100))
    );
    assert_eq!(
        app::live_log_repaint_interval(LifecycleState::Unknown),
        Some(Duration::from_millis(100))
    );
    assert_eq!(
        app::live_log_repaint_interval(LifecycleState::Stopped),
        None
    );
}

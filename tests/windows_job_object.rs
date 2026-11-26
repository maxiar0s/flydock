#![cfg(windows)]

use flydock::lifecycle::command_output_with_timeout;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

const CREATE_SUSPENDED: u32 = 0x0000_0004;
const WAIT_OBJECT_0: u32 = 0;
const STILL_ACTIVE: u32 = 259;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const PROCESS_ACCESS: u32 = PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE;
const FIXTURE_TIMEOUT_MS: u32 = 15_000;
static COMMAND_OUTPUT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn large_child_output_does_not_block_until_command_timeout() {
    let _serial = COMMAND_OUTPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::process::Command;
    use std::time::Duration;

    const OUTPUT_BYTES: usize = 256 * 1024;
    let script = format!("[Console]::Out.Write('x' * {OUTPUT_BYTES}); exit 0");
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);

    let output = command_output_with_timeout(&mut command, Duration::from_secs(5)).unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), OUTPUT_BYTES);
    assert!(output.stderr.is_empty());
}

#[test]
fn command_timeout_kills_child_and_returns_within_bounded_reap_time() {
    let _serial = COMMAND_OUTPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::process::Command;
    use std::time::{Duration, Instant};

    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 30"]);
    let started = Instant::now();
    let error = command_output_with_timeout(&mut command, Duration::from_millis(100)).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5), "timeout cleanup was unbounded");
}

#[test]
fn output_over_capture_limit_fails_and_stops_the_child() {
    let _serial = COMMAND_OUTPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::process::Command;
    use std::time::Duration;

    let script = "$bytes = [byte[]]::new(1048576); $stream = [Console]::OpenStandardOutput(); for ($i = 0; $i -lt 20; $i++) { $stream.Write($bytes, 0, $bytes.Length) }; $stream.Flush(); Start-Sleep -Seconds 30";
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-Command", script]);

    let error = command_output_with_timeout(&mut command, Duration::from_secs(10)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn spawn_failure_removes_temporary_output_files() {
    let _serial = COMMAND_OUTPUT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    use std::collections::BTreeSet;
    use std::process::Command;
    use std::time::Duration;

    let prefix = format!("flydock-command-output-{}-", std::process::id());
    let matching_files = || {
        std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                entry.file_name().to_str().and_then(|name| {
                    name.starts_with(&prefix).then(|| name.to_owned())
                })
            })
            .collect::<BTreeSet<_>>()
    };
    let before = matching_files();
    let missing = std::env::temp_dir().join(format!(
        "flydock-missing-executable-{}-{}.exe",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut command = Command::new(missing);

    let error = command_output_with_timeout(&mut command, Duration::from_secs(5)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(matching_files(), before, "failed spawn leaked output files");
}

#[repr(C)]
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
    stdin: *mut c_void,
    stdout: *mut c_void,
    stderr: *mut c_void,
}

#[repr(C)]
struct ProcessInformation {
    process: *mut c_void,
    thread: *mut c_void,
    process_id: u32,
    thread_id: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
    fn CreateProcessW(
        application_name: *const u16,
        command_line: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit_handles: i32,
        creation_flags: u32,
        environment: *const c_void,
        current_directory: *const u16,
        startup_info: *const StartupInfoW,
        process_information: *mut ProcessInformation,
    ) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn IsProcessInJob(process: *mut c_void, job: *mut c_void, result: *mut i32) -> i32;
    fn GetProcessId(process: *mut c_void) -> u32;
    fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(process: *mut c_void, flags: u32, name: *mut u16, size: *mut u32) -> i32;
    fn TerminateProcess(process: *mut c_void, exit_code: u32) -> i32;
    fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[repr(C)]
struct ProcessBasicInformation {
    exit_status: i32,
    peb_base_address: *mut c_void,
    affinity_mask: usize,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: *mut c_void,
        information_class: u32,
        information: *mut c_void,
        information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

struct ProcessHandle(*mut c_void);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                CloseHandle(self.0);
            }
        }
    }
}

struct FixtureDirectory(std::path::PathBuf);

impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Handles {
    job: *mut c_void,
    process: *mut c_void,
    thread: *mut c_void,
    assigned: bool,
    completed: bool,
}

impl Drop for Handles {
    fn drop(&mut self) {
        unsafe {
            if !self.completed {
                if self.assigned && !self.job.is_null() {
                    TerminateJobObject(self.job, 1);
                } else if !self.process.is_null() {
                    TerminateProcess(self.process, 1);
                }
                if !self.process.is_null() {
                    WaitForSingleObject(self.process, FIXTURE_TIMEOUT_MS);
                }
            }
            if !self.thread.is_null() {
                CloseHandle(self.thread);
            }
            if !self.process.is_null() {
                CloseHandle(self.process);
            }
            if !self.job.is_null() {
                CloseHandle(self.job);
            }
        }
    }
}

#[test]
fn suspended_powershell_fixture_is_assigned_and_identity_checked_before_resume() {
    let application_path = std::env::var_os("WINDIR")
        .expect("WINDIR must be set on Windows")
        .into_string()
        .expect("WINDIR must be Unicode")
        + r"\System32\WindowsPowerShell\v1.0\powershell.exe";
    let application: Vec<u16> = std::ffi::OsStr::new(&application_path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let command = "powershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep -Milliseconds 200; exit 0\"";
    let mut command_line: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();

    let mut handles = Handles {
        job: null_mut(),
        process: null_mut(),
        thread: null_mut(),
        assigned: false,
        completed: false,
    };
    let mut process_info = ProcessInformation {
        process: null_mut(),
        thread: null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    let startup = StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        reserved: null_mut(),
        desktop: null_mut(),
        title: null_mut(),
        x: 0,
        y: 0,
        x_size: 0,
        y_size: 0,
        x_count_chars: 0,
        y_count_chars: 0,
        fill_attribute: 0,
        flags: 0,
        show_window: 0,
        reserved2_size: 0,
        reserved2: null_mut(),
        stdin: null_mut(),
        stdout: null_mut(),
        stderr: null_mut(),
    };

    unsafe {
        handles.job = CreateJobObjectW(null(), null());
        assert!(!handles.job.is_null(), "CreateJobObjectW failed");
        assert_ne!(
            CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED,
                null(),
                null(),
                &startup,
                &mut process_info,
            ),
            0,
            "CreateProcessW failed"
        );
        handles.process = process_info.process;
        handles.thread = process_info.thread;

        assert_eq!(GetProcessId(handles.process), process_info.process_id);
        let mut in_job = 1;
        assert_ne!(IsProcessInJob(handles.process, handles.job, &mut in_job), 0);
        assert_eq!(in_job, 0, "new process unexpectedly belongs to fixture job");

        assert_ne!(
            AssignProcessToJobObject(handles.job, handles.process),
            0,
            "AssignProcessToJobObject failed"
        );
        handles.assigned = true;
        assert_ne!(IsProcessInJob(handles.process, handles.job, &mut in_job), 0);
        assert_eq!(in_job, 1, "fixture process membership was not confirmed");
        assert_eq!(ResumeThread(handles.thread), 1, "ResumeThread failed");
        assert_eq!(
            WaitForSingleObject(handles.process, FIXTURE_TIMEOUT_MS),
            WAIT_OBJECT_0,
            "fixture process did not exit"
        );
        handles.completed = true;
        let mut exit_code = STILL_ACTIVE;
        assert_ne!(GetExitCodeProcess(handles.process, &mut exit_code), 0);
        assert_eq!(exit_code, 0, "PowerShell fixture exited unsuccessfully");
    }
}

#[test]
fn suspended_launcher_descendant_inherits_job_membership_and_exits_under_retained_identity() {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    let windows_dir = std::env::var_os("WINDIR")
        .expect("WINDIR must be set on Windows")
        .into_string()
        .expect("WINDIR must be Unicode");
    let powershell = format!(r"{windows_dir}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let application: Vec<u16> = std::ffi::OsStr::new(&powershell)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock must be after UNIX epoch")
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "flydock-job-descendant-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir(&directory).expect("create isolated fixture directory");
    let _directory = FixtureDirectory(directory.clone());
    let pid_file = directory.join("child-pid.txt");
    let ready_file = directory.join("child-ready.txt");
    let gate_file = directory.join("child-release.txt");
    let quote_ps = |value: &str| format!("'{}'", value.replace('\'', "''"));
    let child_script = format!(
        "[IO.File]::WriteAllText({}, [string]$PID); while (-not [IO.File]::Exists({})) {{ Start-Sleep -Milliseconds 20 }}; exit 0",
        quote_ps(&ready_file.to_string_lossy()),
        quote_ps(&gate_file.to_string_lossy()),
    );
    let child_encoded = base64_encode(
        &child_script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let child_arguments = format!("-NoProfile -NonInteractive -EncodedCommand {child_encoded}");
    let script = format!(
        "$child = Start-Process -FilePath {} -ArgumentList {} -PassThru; [IO.File]::WriteAllText({}, [string]$child.Id); Wait-Process -Id $child.Id; exit 0",
        quote_ps(&powershell),
        quote_ps(&child_arguments),
        quote_ps(&pid_file.to_string_lossy()),
    );
    let encoded_script = base64_encode(
        &script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let command = format!("powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded_script}");
    let mut command_line: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();

    let mut handles = Handles {
        job: null_mut(),
        process: null_mut(),
        thread: null_mut(),
        assigned: false,
        completed: false,
    };
    let mut process_info = ProcessInformation {
        process: null_mut(),
        thread: null_mut(),
        process_id: 0,
        thread_id: 0,
    };
    let startup = StartupInfoW {
        cb: std::mem::size_of::<StartupInfoW>() as u32,
        reserved: null_mut(),
        desktop: null_mut(),
        title: null_mut(),
        x: 0,
        y: 0,
        x_size: 0,
        y_size: 0,
        x_count_chars: 0,
        y_count_chars: 0,
        fill_attribute: 0,
        flags: 0,
        show_window: 0,
        reserved2_size: 0,
        reserved2: null_mut(),
        stdin: null_mut(),
        stdout: null_mut(),
        stderr: null_mut(),
    };

    unsafe {
        handles.job = CreateJobObjectW(null(), null());
        assert!(!handles.job.is_null(), "CreateJobObjectW failed");
        assert_ne!(
            CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                0,
                CREATE_SUSPENDED,
                null(),
                null(),
                &startup,
                &mut process_info,
            ),
            0,
            "CreateProcessW failed"
        );
        handles.process = process_info.process;
        handles.thread = process_info.thread;
        assert_eq!(GetProcessId(handles.process), process_info.process_id);
        assert_ne!(AssignProcessToJobObject(handles.job, handles.process), 0);
        handles.assigned = true;
        let mut in_job = 0;
        assert_ne!(IsProcessInJob(handles.process, handles.job, &mut in_job), 0);
        assert_eq!(in_job, 1, "suspended launcher is not a member of the job");
        assert_eq!(ResumeThread(handles.thread), 1, "ResumeThread failed");

        let deadline = Instant::now() + Duration::from_millis(FIXTURE_TIMEOUT_MS as u64);
        while (!pid_file.exists() || !ready_file.exists()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(pid_file.exists(), "launcher did not publish descendant PID");
        assert!(ready_file.exists(), "descendant did not signal readiness");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("read launcher-reported descendant PID")
            .trim()
            .parse()
            .expect("launcher-reported descendant PID must be numeric");
        let ready_pid: u32 = std::fs::read_to_string(&ready_file)
            .expect("read descendant self-reported PID")
            .trim()
            .parse()
            .expect("descendant self-reported PID must be numeric");
        assert_eq!(ready_pid, pid, "launcher PID and descendant self-identity differ");
        let child = ProcessHandle(OpenProcess(PROCESS_ACCESS, 0, pid));
        assert!(!child.0.is_null(), "OpenProcess failed for descendant PID {pid}");
        assert_eq!(GetProcessId(child.0), pid, "retained handle PID mismatch");
        let mut basic_info = std::mem::MaybeUninit::<ProcessBasicInformation>::uninit();
        let mut returned = 0;
        assert!(
            NtQueryInformationProcess(
                child.0,
                0,
                basic_info.as_mut_ptr().cast(),
                std::mem::size_of::<ProcessBasicInformation>() as u32,
                &mut returned,
            ) >= 0,
            "NtQueryInformationProcess failed"
        );
        let basic_info = basic_info.assume_init();
        assert_eq!(
            basic_info.inherited_from_unique_process_id as u32,
            process_info.process_id,
            "descendant's OS-reported parent is not the retained launcher process"
        );
        let mut image_path = vec![0_u16; 32_768];
        let mut image_path_len = image_path.len() as u32;
        assert_ne!(
            QueryFullProcessImageNameW(child.0, 0, image_path.as_mut_ptr(), &mut image_path_len),
            0,
            "QueryFullProcessImageNameW failed"
        );
        let actual_image = String::from_utf16_lossy(&image_path[..image_path_len as usize]);
        assert!(
            actual_image.eq_ignore_ascii_case(&powershell),
            "descendant image path was {actual_image:?}, expected {powershell:?}"
        );
        // The handle, self-reported PID, OS parent PID, and image path establish this fixture process,
        // but Job Object membership says nothing about its management endpoint or WildFly identity.
        assert_ne!(IsProcessInJob(child.0, handles.job, &mut in_job), 0);
        assert_eq!(in_job, 1, "descendant did not inherit fixture Job Object");

        std::fs::write(&gate_file, b"release").expect("release synchronized child fixture");
        assert_eq!(
            WaitForSingleObject(child.0, FIXTURE_TIMEOUT_MS),
            WAIT_OBJECT_0,
            "descendant did not exit before fixture timeout"
        );
        let mut child_exit = STILL_ACTIVE;
        assert_ne!(GetExitCodeProcess(child.0, &mut child_exit), 0);
        assert_eq!(child_exit, 0, "descendant fixture exited unsuccessfully");
        assert_eq!(
            WaitForSingleObject(handles.process, FIXTURE_TIMEOUT_MS),
            WAIT_OBJECT_0,
            "launcher did not exit after its child"
        );
        let mut launcher_exit = STILL_ACTIVE;
        assert_ne!(GetExitCodeProcess(handles.process, &mut launcher_exit), 0);
        assert_eq!(launcher_exit, 0, "launcher fixture exited unsuccessfully");
        handles.completed = true;
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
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

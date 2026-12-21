use std::os::fd::{FromRawFd, OwnedFd};
use std::process::{Command, Output, Stdio};

fn closed_pipe() -> OwnedFd {
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    unsafe { libc::close(fds[0]) };
    unsafe { OwnedFd::from_raw_fd(fds[1]) }
}

fn run_into_closed_pipe(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xgtop"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(closed_pipe()))
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

#[test]
fn help_and_version_exit_cleanly_into_a_closed_pipe() {
    for args in [["--help"], ["--version"]] {
        let out = run_into_closed_pipe(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {:?} {err}", out.status);
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
}

#[test]
fn usage_errors_exit_two_with_the_usage_on_stderr() {
    let out = Command::new(env!("CARGO_BIN_EXE_xgtop"))
        .arg("--bogus")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("xgtop: "), "{err}");
    assert!(err.contains("usage: xgtop"), "{err}");
    assert!(out.stdout.is_empty());
}

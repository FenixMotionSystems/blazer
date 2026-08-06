//! Regression: the seccomp filter must be ACCEPTED by bwrap, not just compile.
//!
//! The filter lived behind an env gate with a compile-only test, so nobody
//! noticed bwrap rejecting it with EINVAL: the memfd was handed over with the
//! read offset at EOF. This test applies the filter for real.

#[cfg(target_os = "linux")]
#[test]
fn bwrap_accepts_the_seccomp_filter() {
    if !blazer_common::sandbox::bubblewrap_supported() {
        eprintln!("skip: no bwrap");
        return;
    }
    let fd = blazer_common::sandbox::create_seccomp_fd_inner().expect("seccomp fd");
    let out = std::process::Command::new("bwrap")
        .arg("--ro-bind")
        .arg("/usr")
        .arg("/usr")
        .arg("--ro-bind")
        .arg("/bin")
        .arg("/bin")
        .arg("--ro-bind")
        .arg("/lib")
        .arg("/lib")
        .arg("--ro-bind")
        .arg("/lib64")
        .arg("/lib64")
        .arg("--seccomp")
        .arg(fd.to_string())
        .arg("/bin/echo")
        .arg("seccomp-ok")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "bwrap rejected the seccomp filter: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "seccomp-ok");
}

/// Acceptance is not enforcement. The test above proves bwrap does not reject
/// the filter; this one proves the filter actually stops a denied syscall.
///
/// `unshare` is on the deny list with `kill_thread`, so a process calling it
/// inside the jail should die by SIGSYS. The control run matters as much as the
/// assertion: without the filter the same command has to behave differently, or
/// a failure for some unrelated reason (missing binary, no permissions in the
/// jail) would look exactly like the filter working — and the test would pass
/// while protecting nothing, which is the failure mode this whole file exists
/// to correct.
#[cfg(target_os = "linux")]
#[test]
fn the_filter_actually_stops_a_denied_syscall() {
    use std::os::unix::process::ExitStatusExt;

    if !blazer_common::sandbox::bubblewrap_supported() {
        eprintln!("skip: no bwrap");
        return;
    }

    fn run_unshare(seccomp_fd: Option<i32>) -> std::process::ExitStatus {
        let mut cmd = std::process::Command::new("bwrap");
        for dir in ["/usr", "/bin", "/lib", "/lib64"] {
            if std::path::Path::new(dir).exists() {
                cmd.arg("--ro-bind").arg(dir).arg(dir);
            }
        }
        if let Some(fd) = seccomp_fd {
            cmd.arg("--seccomp").arg(fd.to_string());
        }
        // `unshare(CLONE_NEWUSER)` needs no privileges, so an unfiltered run
        // gets far enough to prove the syscall itself is what the filter stops.
        cmd.arg("unshare").arg("--user").arg("true");
        cmd.output().expect("bwrap runs").status
    }

    let control = run_unshare(None);
    if !control.success() {
        eprintln!(
            "skip: unshare already fails unfiltered here ({control:?}) — the \
             comparison would prove nothing"
        );
        return;
    }

    let fd = blazer_common::sandbox::create_seccomp_fd_inner().expect("seccomp fd");
    let filtered = run_unshare(Some(fd));

    assert!(
        !filtered.success(),
        "the filter let a denied syscall through: {filtered:?}"
    );
    // `kill_thread` produces SIGSYS (31). bwrap does not die of it itself — it
    // reaps the child and reports the death as an exit status, so the evidence
    // arrives as 128+31 rather than as a signal on this process. Accept either,
    // and nothing else: an ordinary non-zero exit would mean the command failed
    // for some unrelated reason and the filter is still unproven.
    let killed_by_sigsys =
        filtered.signal() == Some(31) || filtered.code() == Some(128 + 31);
    assert!(
        killed_by_sigsys,
        "expected the denied syscall to be killed with SIGSYS, got {filtered:?}"
    );
}

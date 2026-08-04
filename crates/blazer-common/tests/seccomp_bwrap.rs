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

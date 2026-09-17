//! Record which commit this binary was built from.
//!
//! Asked for 2026-09-17, after a real problem: the binary in `~/.local/bin`
//! reported `blazer 0.1.0`, exactly like every build before and after it, so
//! there was no way to tell whether the build that failed a compaction already
//! carried the fix for it. Everything here is best-effort — a build from a
//! tarball, or inside an image with no `.git`, simply says nothing rather than
//! inventing a commit.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn main() {
    // `BLAZER_GIT_SHA` was already read by `cli::version_text` and had never
    // been set by anything — the same "written, half-wired, hanging off
    // nothing" shape the pending list keeps finding. Setting it here connects
    // what was already there instead of adding a second name for it.
    if let Some(hash) = git(&["rev-parse", "--short=8", "HEAD"]) {
        println!("cargo:rustc-env=BLAZER_GIT_SHA={hash}");
    }
    // `--porcelain` prints one line per changed path, so any output at all
    // means this build does not match its commit.
    let dirty = git(&["status", "--porcelain"]).is_some();
    println!("cargo:rustc-env=BLAZER_GIT_DIRTY={}", u8::from(dirty));

    // The commit's own date, not the build machine's clock: two people
    // building the same commit should get the same answer.
    if let Some(date) = git(&["log", "-1", "--format=%cd", "--date=format:%Y-%m-%d"]) {
        println!("cargo:rustc-env=BLAZER_BUILD_DATE={date}");
    }

    // Rebuild when the checkout moves. Missing paths are fine: cargo treats an
    // absent rerun-if-changed target as "no constraint", which is what a build
    // with no `.git` wants anyway.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/index");
}

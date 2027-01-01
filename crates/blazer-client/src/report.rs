//! `blazer report` — one file to attach to an issue.
//!
//! Everything in it comes from a closed list: what the machine is, which build
//! this is, and the counters of [`crate::problems`]. No paths, no names, no
//! addresses, no messages, no configuration values. What cannot be written
//! safely is left out rather than masked, and nothing is ever sent: the file
//! stays on disk and its whole content is printed, so the person sees exactly
//! what they would be sharing.
//!
//! It is written in English whatever the interface speaks, because it is read
//! in a public issue.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use crate::problems::{self, Problems};

const ISSUES: &str = "https://github.com/FenixMotionSystems/blazer/issues/new/choose";

/// A value read from the environment, only if it looks like the short
/// identifier it should be. Anything else could be somebody's text.
fn identifier(value: Option<String>) -> String {
    match value.map(|v| v.trim().to_string()) {
        None => "not set".into(),
        Some(v) if v.is_empty() => "not set".into(),
        Some(v)
            if v.len() <= 40
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) =>
        {
            v
        }
        Some(_) => "unusual value, left out".into(),
    }
}

fn env(name: &str) -> String {
    identifier(std::env::var(name).ok())
}

/// `7.3.11` out of `7.3.11-ana-laptop`: a self-built kernel can carry a name.
fn leading_version(text: &str) -> String {
    let version: String = text
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if version.is_empty() {
        "unknown".into()
    } else {
        version
    }
}

#[cfg(target_arch = "x86_64")]
fn cpu_name() -> Option<String> {
    use std::arch::x86_64::__cpuid;
    // The processor names itself, the same way on every system.
    if __cpuid(0x8000_0000).eax < 0x8000_0004 {
        return None;
    }
    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002..=0x8000_0004u32 {
        let part = __cpuid(leaf);
        for register in [part.eax, part.ebx, part.ecx, part.edx] {
            bytes.extend_from_slice(&register.to_le_bytes());
        }
    }
    let name: String = bytes
        .into_iter()
        .take_while(|b| *b != 0)
        .filter(|b| b.is_ascii_graphic() || *b == b' ')
        .map(char::from)
        .collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some(name)
}

#[cfg(not(target_arch = "x86_64"))]
fn cpu_name() -> Option<String> {
    None
}

#[cfg(target_arch = "x86_64")]
fn cpu_features() -> String {
    let features: Vec<&str> = [
        ("sse4.2", std::is_x86_feature_detected!("sse4.2")),
        ("avx", std::is_x86_feature_detected!("avx")),
        ("avx2", std::is_x86_feature_detected!("avx2")),
        ("avx512f", std::is_x86_feature_detected!("avx512f")),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect();
    if features.is_empty() {
        "none of sse4.2, avx, avx2, avx512f".into()
    } else {
        features.join(", ")
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn cpu_features() -> String {
    "not read on this architecture".into()
}

#[cfg(target_os = "linux")]
fn memory_gib() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kib: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some((kib + 512 * 1024) / (1024 * 1024))
}

#[cfg(windows)]
fn memory_gib() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure is ours and carries its own size, as the call asks.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullTotalPhys + (1 << 29)) >> 30)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn memory_gib() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |name: &str| {
        identifier(release.lines().find_map(|line| {
            line.strip_prefix(name)?
                .strip_prefix('=')
                .map(|v| v.trim_matches('"').to_string())
        }))
    };
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut out = format!(
        "Linux, {} {}, kernel {}",
        field("ID"),
        field("VERSION_ID"),
        leading_version(&kernel)
    );
    if kernel.to_lowercase().contains("microsoft") {
        out.push_str(", WSL");
    }
    if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
        out.push_str(", container");
    }
    out
}

#[cfg(windows)]
fn system() -> String {
    // `ver` prints a translated sentence; only its number is taken.
    let text = std::process::Command::new("cmd")
        .args(["/C", "ver"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let number = text.find(|c: char| c.is_ascii_digit()).map_or("", |at| &text[at..]);
    windows_name(&leading_version(number))
}

/// Windows 11 still calls itself 10.0; only the build number tells them apart,
/// from 22000 on. The number stays, because it is what pins a failure down.
#[cfg(any(windows, test))]
fn windows_name(version: &str) -> String {
    let build: u32 = version.split('.').nth(2).and_then(|b| b.parse().ok()).unwrap_or(0);
    match build {
        22_000.. => format!("Windows 11 ({version})"),
        10_240.. => format!("Windows 10 ({version})"),
        _ => format!("Windows {version}"),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn system() -> String {
    std::env::consts::OS.to_string()
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn c_library() -> String {
    // SAFETY: returns a static, NUL-terminated string.
    let text = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
    format!("glibc {}", leading_version(&text.to_string_lossy()))
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn c_library() -> String {
    "not glibc".into()
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn json_state(path: &Path) -> &'static str {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "none",
        Err(_) => "cannot be read",
        Ok(text) if serde_json::from_str::<serde_json::Value>(&text).is_ok() => "ok",
        Ok(_) => "damaged",
    }
}

fn toml_state(path: &Path) -> &'static str {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "none",
        Err(_) => "cannot be read",
        Ok(text) if text.parse::<toml::Table>().is_ok() => "ok",
        Ok(_) => "damaged",
    }
}

fn facts(dir: &Path) -> Vec<(&'static str, String)> {
    let size = crossterm::terminal::size()
        .map(|(columns, rows)| format!("{columns}x{rows}"))
        .unwrap_or_else(|_| "no terminal".into());
    let writable = tempfile_in(dir);
    vec![
        ("Blazer", crate::cli::version_number().to_string()),
        (
            "Commit",
            identifier(option_env!("BLAZER_GIT_SHA").map(str::to_string)),
        ),
        ("System", system()),
        ("C library", c_library()),
        (
            "Processor",
            cpu_name().unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        ),
        (
            "Threads",
            std::thread::available_parallelism()
                .map_or_else(|_| "unknown".into(), |n| n.to_string()),
        ),
        ("Instructions", cpu_features()),
        (
            "Memory",
            memory_gib().map_or_else(|| "unknown".into(), |gib| format!("{gib} GiB")),
        ),
        (
            "Terminal",
            format!(
                "TERM {}, program {}, COLORTERM {}, {size}",
                env("TERM"),
                env("TERM_PROGRAM"),
                env("COLORTERM")
            ),
        ),
        (
            "Inside",
            format!(
                "tmux {}, SSH {}, Windows Terminal {}",
                yes_no(std::env::var_os("TMUX").is_some()),
                yes_no(std::env::var_os("SSH_CONNECTION").is_some()),
                yes_no(std::env::var_os("WT_SESSION").is_some())
            ),
        ),
        (
            "Blazer folder",
            format!("writable {}", yes_no(writable)),
        ),
        (
            "Its files",
            format!(
                "client.toml {}, auth.json {}, providers.json {}",
                toml_state(&dir.join("client.toml")),
                json_state(&dir.join("auth.json")),
                json_state(&dir.join("providers.json"))
            ),
        ),
    ]
}

/// Whether a file can really be created there: permissions, a full disk and a
/// read-only mount all answer the same way.
fn tempfile_in(dir: &Path) -> bool {
    let probe = dir.join(format!(".report-probe-{}", std::process::id()));
    let ok = std::fs::create_dir_all(dir).is_ok() && std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

fn render(facts: &[(&str, String)], problems: &Problems) -> String {
    let mut out = String::from("## Blazer report\n\n| | |\n|---|---|\n");
    for (name, value) in facts {
        let _ = writeln!(out, "| {name} | {value} |");
    }
    out.push_str("\n### Problems seen\n\n");
    if problems.is_empty() {
        out.push_str("None recorded.\n");
    } else {
        let mut rows: Vec<_> = problems.iter().collect();
        // What stops the program first; then what happens most.
        let weight = |key: &str| match key.split(' ').next() {
            Some("START") => 0,
            Some("PANIC") => 1,
            Some("EXIT") => 2,
            Some("ERROR") => 3,
            _ => 4,
        };
        rows.sort_by(|a, b| {
            weight(a.0)
                .cmp(&weight(b.0))
                .then(b.1.count.cmp(&a.1.count))
                .then(a.0.cmp(b.0))
        });
        out.push_str("| What and where | Times | First | Last | Build |\n|---|---|---|---|---|\n");
        for (key, problem) in rows {
            let _ = writeln!(
                out,
                "| {key} | {} | {} | {} | {} |",
                problem.count, problem.first, problem.last, problem.version
            );
        }
    }
    out.push_str(
        "\n_Generated by `blazer report`. It carries no keys, paths, names, messages or conversations._\n",
    );
    out
}

/// `BLAZER_LANG` if it is set, and the system's language otherwise.
fn spanish() -> bool {
    std::env::var("BLAZER_LANG")
        .ok()
        .filter(|lang| !lang.trim().is_empty())
        .or_else(sys_locale::get_locale)
        .is_some_and(|lang| lang.to_lowercase().starts_with("es"))
}

/// The line that points here after a failure, in the person's language.
pub fn hint() -> &'static str {
    if spanish() {
        "Para avisar del fallo: «blazer report» prepara un fichero sin claves ni conversaciones."
    } else {
        "To report this: `blazer report` prepares a file with no keys or conversations in it."
    }
}

pub fn run() -> Result<()> {
    let dir = blazer_core::blazer_dir();
    problems::collect_unfinished_starts(&dir);
    let text = render(&facts(&dir), &problems::load(&dir));
    println!("{text}");

    let folder = dir.join("reports");
    let name = format!("blazer-report-{}.md", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = folder.join(name);
    let saved = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, &text));
    // On stderr, so `blazer report > file` holds the report and nothing else.
    if spanish() {
        match &saved {
            Ok(()) => eprintln!("Guardado en {}", path.display()),
            Err(_) => eprintln!("No se pudo guardar; copia el texto de arriba."),
        }
        eprintln!("No se ha enviado nada. Adjúntalo aquí: {ISSUES}");
    } else {
        match &saved {
            Ok(()) => eprintln!("Saved to {}", path.display()),
            Err(_) => eprintln!("It could not be saved; copy the text above."),
        }
        eprintln!("Nothing was sent. Attach it here: {ISSUES}");
    }
    saved.context("blazer report")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::problems::Problem;

    fn problem(count: u64) -> Problem {
        Problem {
            count,
            first: "2027-01-01".into(),
            last: "2027-01-02".into(),
            version: "0.1.0".into(),
        }
    }

    #[test]
    fn what_stops_the_program_comes_before_what_repeats_most() {
        let problems = Problems::from([
            ("WARN crates/blazer-core/src/a.rs:1".to_string(), problem(900)),
            ("PANIC crates/blazer-core/src/b.rs:2 [other]".to_string(), problem(1)),
            ("START never finished: before the first frame".to_string(), problem(2)),
        ]);
        let text = render(&[("Processor", "AMD Ryzen 9 9950X".into())], &problems);
        let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle}: {text}"));
        assert!(at("Ryzen") < at("START"));
        assert!(at("START") < at("PANIC") && at("PANIC") < at("WARN"));
        assert!(text.contains("| 900 |"));
    }

    #[test]
    fn a_value_that_is_not_an_identifier_is_left_out() {
        assert_eq!(identifier(Some("xterm-kitty".into())), "xterm-kitty");
        for odd in ["/home/ana/x", "hola ana", "a|b", "ana@casa", &"a".repeat(60)] {
            assert_eq!(identifier(Some(odd.into())), "unusual value, left out");
        }
        assert_eq!(leading_version("7.3.11-ana-laptop"), "7.3.11");
        assert_eq!(windows_name("10.0.26300.10253"), "Windows 11 (10.0.26300.10253)");
        assert_eq!(windows_name("10.0.19045.5011"), "Windows 10 (10.0.19045.5011)");
        assert_eq!(windows_name("unknown"), "Windows unknown");
    }

    /// Against real files, with something private in each of them.
    #[test]
    fn nothing_of_the_persons_files_is_in_the_report() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("auth.json"), r#"{"x":"sk-SECRETO"}"#).unwrap();
        std::fs::write(dir.path().join("client.toml"), "server_url = \"https://casa.example\"").unwrap();
        std::fs::write(dir.path().join("providers.json"), "{roto SECRETO").unwrap();

        let text = render(&facts(dir.path()), &Problems::new());

        assert!(
            text.contains("client.toml ok, auth.json ok, providers.json damaged"),
            "{text}"
        );
        let folder = dir.path().to_string_lossy().into_owned();
        for leak in ["SECRETO", "casa.example", folder.as_str()] {
            assert!(!text.contains(leak), "{leak} leaked: {text}");
        }
        if let Some(home) = dirs::home_dir() {
            assert!(!text.contains(&*home.to_string_lossy()), "{text}");
        }
    }
}

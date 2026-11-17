//! Finding out that a newer Blazer exists, and becoming it.
//!
//! Split from the CLI on purpose: the TUI wants the *check* at startup so it
//! can offer an update in a toast, and the CLI wants the check and the
//! install. One implementation, two callers, no chance of the toast and the
//! command disagreeing about what "up to date" means.
//!
//! Nothing here runs on its own. The check is only made when asked, and the
//! install only when the user types the command — an agent that rewrites its
//! own binary because it felt like it is not a feature.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

/// Where releases are published. Overridable so a fork, a mirror, or a test
/// can point somewhere else without a rebuild.
const DEFAULT_REPO: &str = "FenixMotionSystems/blazer";

/// How long to wait before deciding the network is not going to answer.
///
/// Short on purpose: this runs while the interface is starting, and a slow
/// answer that arrives after the user is already working is worth nothing.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// A published release we could install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    /// The binary for THIS platform, if the release shipped one.
    pub asset_url: Option<String>,
    pub notes_url: String,
}

/// The answer to "is there anything newer?".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    /// Nothing newer than what is running.
    UpToDate { current: String },
    /// Something newer exists.
    Available(Release),
    /// We could not find out, and the reason is worth showing rather than
    /// swallowing — "no releases published yet" is the honest answer today,
    /// and it must not look like "you are up to date".
    Unknown { reason: String },
}

/// The repository releases are read from.
pub fn repo() -> String {
    std::env::var("BLAZER_UPDATE_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_string())
}

/// The asset name this platform installs.
///
/// This is a CONTRACT with whatever publishes the releases: the workflow has
/// to name its files this way or `update` will find a release and no binary in
/// it. Kept as one function so there is a single place to read the convention.
pub fn asset_name() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = std::env::consts::ARCH;
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    format!("blazer-{os}-{arch}{suffix}")
}

/// Compare two versions the way a human would read them.
///
/// Tags may or may not carry a leading `v`, and anything after the numbers
/// (`-rc1`, `+build`) is ignored for ordering — a pre-release of a higher
/// number still counts as higher, which is wrong by strict semver and right
/// for "should I offer this to the user".
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let parse = |raw: &str| -> Vec<u64> {
        raw.trim()
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let left = parse(left);
    let right = parse(right);
    let width = left.len().max(right.len());
    for index in 0..width {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

/// Read the latest release and say whether it beats `current`.
pub async fn check(current: &str) -> UpdateStatus {
    match fetch_latest().await {
        Ok(Some(release)) => {
            if compare_versions(&release.version, current) == Ordering::Greater {
                UpdateStatus::Available(release)
            } else {
                UpdateStatus::UpToDate {
                    current: current.to_string(),
                }
            }
        }
        Ok(None) => UpdateStatus::Unknown {
            reason: format!("{} todavía no tiene releases publicadas.", repo()),
        },
        Err(error) => UpdateStatus::Unknown {
            reason: error.to_string(),
        },
    }
}

async fn fetch_latest() -> Result<Option<Release>> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", repo());
    let client = reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .user_agent(format!("blazer/{}", crate::cli::version_number()))
        .build()
        .context("no se pudo preparar el cliente HTTP")?;

    let response = client.get(&url).send().await.context("sin respuesta")?;

    // A repository with no releases answers 404, which is not an error worth
    // shouting about — it is simply the state Blazer is in before its first
    // release, and the caller renders it as such.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(anyhow!("GitHub respondió {}", response.status()));
    }

    let body: serde_json::Value = response.json().await.context("respuesta ilegible")?;
    let version = body
        .get("tag_name")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow!("la release no trae tag_name"))?
        .to_string();

    let wanted = asset_name();
    let asset_url = body
        .get("assets")
        .and_then(|value| value.as_array())
        .and_then(|assets| {
            assets.iter().find_map(|asset| {
                let name = asset.get("name")?.as_str()?;
                (name == wanted)
                    .then(|| asset.get("browser_download_url")?.as_str())
                    .flatten()
                    .map(str::to_string)
            })
        });

    let notes_url = body
        .get("html_url")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();

    Ok(Some(Release {
        version,
        asset_url,
        notes_url,
    }))
}

/// Download `release` and put it where this binary is running from.
///
/// The swap is a RENAME, never a copy over the top. Linux refuses to write
/// into a file that is currently executing (`ETXTBSY`) — we hit exactly that
/// installing a build while the interface was open — but it is perfectly happy
/// to replace a directory entry. The running process keeps the old inode and
/// the next launch gets the new one, so an update never corrupts a session
/// that is already open.
///
/// The download lands next to the target rather than in `/tmp` so the rename
/// stays inside one filesystem; across filesystems it would fall back to a
/// copy and bring the whole problem back.
pub async fn install(release: &Release) -> Result<PathBuf> {
    let Some(url) = release.asset_url.as_deref() else {
        return Err(anyhow!(
            "la release {} no trae un binario para {}",
            release.version,
            asset_name()
        ));
    };

    let target = std::env::current_exe().context("no sé desde dónde me estoy ejecutando")?;
    let directory = target
        .parent()
        .ok_or_else(|| anyhow!("el binario no está dentro de ninguna carpeta"))?;

    let client = reqwest::Client::builder()
        .user_agent(format!("blazer/{}", crate::cli::version_number()))
        .build()?;
    let bytes = client
        .get(url)
        .send()
        .await
        .context("no se pudo descargar")?
        .error_for_status()
        .context("la descarga falló")?
        .bytes()
        .await
        .context("la descarga se cortó")?;

    // An empty or tiny file means the download failed in a way the HTTP status
    // did not report. Swapping it in would leave the user with no working
    // binary and no way to run `blazer update` to fix it.
    if bytes.len() < 1024 {
        return Err(anyhow!(
            "la descarga son solo {} bytes; no parece un binario",
            bytes.len()
        ));
    }

    let staged = directory.join(format!(".blazer-update-{}", std::process::id()));
    std::fs::write(&staged, &bytes)
        .with_context(|| format!("no se pudo escribir en {}", staged.display()))?;
    make_executable(&staged)?;

    std::fs::rename(&staged, &target).with_context(|| {
        format!(
            "no se pudo poner el binario nuevo en {} (se queda en {})",
            target.display(),
            staged.display()
        )
    })?;

    Ok(target)
}

/// `blazer update` / `blazer update --check`.
pub async fn run_cli(check_only: bool) -> Result<()> {
    let paint = crate::cli::Paint::new();
    let current = crate::cli::version_number();

    print!("{}", crate::cli::banner(&paint));
    println!("{}", paint.dim(&format!("Mirando {}…", repo())));
    match check(current).await {
        UpdateStatus::UpToDate { current } => {
            println!("{} blazer {} es la última.", paint.good("✓"), current);
            Ok(())
        }
        UpdateStatus::Unknown { reason } => {
            // Not an error exit: "there is nothing published yet" is the
            // expected answer until the first release, and a non-zero status
            // would make every wrapper script think the update broke.
            println!("{} {}", paint.warn("·"), reason);
            println!("  {}", paint.dim(&format!("Estás en la {current}.")));
            Ok(())
        }
        UpdateStatus::Available(release) => {
            println!(
                "{} hay una {} (tienes la {}).",
                paint.brand("↑"),
                paint.bold(&release.version),
                current
            );
            if !release.notes_url.is_empty() {
                println!("  {}", paint.dim(&release.notes_url));
            }
            if check_only {
                println!(
                    "  {}",
                    paint.dim("Ejecuta «blazer update» para instalarla.")
                );
                return Ok(());
            }
            let path = install(&release).await?;
            println!("{} instalada en {}.", paint.good("✓"), path.display());
            println!(
                "  {}",
                paint.dim("Si tenías Blazer abierto, ciérralo y vuelve a abrirlo.")
            );
            Ok(())
        }
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

/// The leftovers a previous update left beside the running binary.
///
/// Windows refuses to overwrite a running image, so the updater renames the old
/// binary to `blazer.old.exe` and copies the new one into its place; that file
/// stays locked until its process ends. `exe_name` is the running executable's
/// own name, so `blazer.exe` matches `blazer.old.exe`, `blazer.old-2.exe` and
/// friends — and nothing else in the folder.
#[cfg(any(windows, test))]
fn old_executable_paths(dir: &Path, exe_name: &str) -> Vec<PathBuf> {
    let stem = exe_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(exe_name);
    let prefix = format!("{stem}.old");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_file()).unwrap_or(false))
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.len() > prefix.len()
                && name.starts_with(&prefix)
                && name
                    .rsplit_once('.')
                    .map(|(_, extension)| extension.eq_ignore_ascii_case("exe"))
                    .unwrap_or(false)
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    found
}

/// Delete what a previous update left behind, without saying anything.
///
/// Called at startup on Windows only. A file another process still holds is
/// simply left for the next run.
#[cfg(windows)]
pub fn sweep_old_executables() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let Some(name) = exe.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    for leftover in old_executable_paths(dir, name) {
        let _ = std::fs::remove_file(leftover);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bigger_number_is_newer() {
        assert_eq!(compare_versions("0.2.0", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "0.2.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "0.9.9"), Ordering::Greater);
    }

    #[test]
    fn the_leading_v_on_a_tag_is_not_part_of_the_number() {
        // Releases are tagged `v0.2.0`; the binary calls itself `0.2.0`. If the
        // `v` counted, every release would look newer than itself forever.
        assert_eq!(compare_versions("v0.1.0", "0.1.0"), Ordering::Equal);
    }

    #[test]
    fn missing_components_count_as_zero() {
        assert_eq!(compare_versions("1", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.1", "1.0.9"), Ordering::Greater);
    }

    #[test]
    fn suffixes_do_not_affect_the_ordering() {
        assert_eq!(compare_versions("0.2.0-rc1", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0+build7", "0.1.0"), Ordering::Equal);
    }

    #[test]
    fn nonsense_sorts_as_zero_rather_than_panicking() {
        // A tag somebody wrote by hand must not take the process down.
        assert_eq!(compare_versions("banana", "0.0.0"), Ordering::Equal);
    }

    #[test]
    fn the_asset_name_is_specific_to_this_platform() {
        let name = asset_name();
        assert!(name.starts_with("blazer-"), "{name}");
        assert!(name.contains(std::env::consts::ARCH), "{name}");
        #[cfg(windows)]
        assert!(name.ends_with(".exe"), "{name}");
        #[cfg(not(windows))]
        assert!(!name.ends_with(".exe"), "{name}");
    }

    #[test]
    fn the_repository_can_be_pointed_elsewhere() {
        // Not asserting on the default while the env var may be set by the
        // surrounding shell: what matters is that the override is read.
        std::env::set_var("BLAZER_UPDATE_REPO", "alguien/otro");
        assert_eq!(repo(), "alguien/otro");
        std::env::remove_var("BLAZER_UPDATE_REPO");
    }

    /// Windows will not let an update overwrite a running image, so the old
    /// binary is renamed aside (`blazer.old.exe`) and the new one copied into
    /// its place; the leftover stays locked until its process ends. Every order
    /// sweeps them at startup, so the sweep has to name exactly the leftovers
    /// and nothing else that lives beside the executable.
    #[test]
    fn only_the_old_binaries_beside_the_running_one_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "blazer.exe",
            "blazer.old.exe",
            "blazer.old-2.exe",
            "blazer.old1.EXE",
            "blazer.older.txt",
            "otro.old.exe",
            "blazer.old",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }

        let found: Vec<String> = old_executable_paths(dir.path(), "blazer.exe")
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            found,
            ["blazer.old-2.exe", "blazer.old.exe", "blazer.old1.EXE"]
        );
        // The running binary is never one of them.
        assert!(old_executable_paths(dir.path(), "blazer.old.exe")
            .iter()
            .all(|path| path.file_name().unwrap() != "blazer.old.exe"));
    }
}

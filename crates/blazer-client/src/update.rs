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

use blazer_common::lang::pick;
use blazer_common::tx;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

/// Where releases are published. Overridable so a fork, a mirror, or a test
/// can point somewhere else without a rebuild.
const DEFAULT_REPO: &str = "FenixMotionSystems/blazer";

/// The manifest that travels beside the binaries in every release.
///
/// One name for one file: the workflow writes it, the two install scripts read
/// it, and `install` refuses to put anything on disk that this file does not
/// vouch for. The names agreeing is the whole contract (see the test at the
/// bottom of this module).
pub const CHECKSUMS_ASSET: &str = "SHA256SUMS";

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
    /// `SHA256SUMS`, if the release shipped one. It has to: nothing is
    /// installed without it.
    pub checksums_url: Option<String>,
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
///
/// One name for every surface: `BLAZER_REPO` is what `install.sh` and
/// `install.ps1` read, so it is what this reads too — a fork that sets it
/// installs from the fork and then watches the fork for updates. The name this
/// function used on its own for a while, `BLAZER_UPDATE_REPO`, is still read
/// second, for a shell that already carries it; a value that is empty or only
/// spaces is not a repository and falls through.
pub fn repo() -> String {
    ["BLAZER_REPO", "BLAZER_UPDATE_REPO"]
        .iter()
        .find_map(|name| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

/// An optional token, for a repository the world cannot read.
///
/// The public channel needs nothing: GitHub serves public releases to anyone.
/// A private fork (or this repository before it is opened) answers 404 without
/// credentials, which looks exactly like "no releases yet" — so the token is
/// read from the environment, never from a file, and never printed.
fn github_token() -> Option<String> {
    std::env::var("BLAZER_GITHUB_TOKEN")
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

/// The headers both requests go out with.
fn default_headers() -> reqwest::header::HeaderMap {
    use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
    let mut headers = HeaderMap::new();
    if let Some(token) = github_token() {
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            headers.insert(AUTHORIZATION, value);
        }
    }
    headers
}

/// The asset name this platform installs.
///
/// This is a CONTRACT with whatever publishes the releases: the workflow has
/// to name its files this way or `update` will find a release and no binary in
/// it. Kept as one function so there is a single place to read the convention.
pub fn asset_name() -> String {
    asset_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// The same rule, for any platform.
///
/// `macos` is the name Rust gives this system and `darwin` the one the rest of
/// the world uses for its binaries; only Windows carries an extension. The
/// install scripts spell the same names out by hand, which is why the names are
/// pinned by a test and not only by a comment.
pub fn asset_name_for(os: &str, arch: &str) -> String {
    let os = match os {
        "macos" => "darwin",
        other => other,
    };
    let suffix = if os == "windows" { ".exe" } else { "" };
    format!("blazer-{os}-{arch}{suffix}")
}

/// The SHA-256 of `bytes`, in the lowercase hex `sha256sum` prints.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// The hash `manifest` gives for `file`.
///
/// `SHA256SUMS` is plain text: a 64-character hex hash, whitespace, and the file
/// name, with a `*` before it when it was written in binary mode (`sha256sum
/// -b`, and the PowerShell job). Anything that is not a full hash is not a
/// checksum and is skipped rather than compared.
fn checksum_for(manifest: &str, file: &str) -> Option<String> {
    manifest.lines().find_map(|line| {
        let (hash, rest) = line.trim().split_once(char::is_whitespace)?;
        let name = rest.trim_start().trim_start_matches('*').trim();
        let is_hash = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit());
        (is_hash && name == file).then(|| hash.to_ascii_lowercase())
    })
}

/// Refuse bytes that are not the ones the release published.
///
/// Pure, so the check that guards the swap is tested without a network: a
/// mismatched download is the one case where installing would leave the user
/// with no working binary and no `blazer update` to fix it.
fn verify_download(file: &str, bytes: &[u8], manifest: &str) -> Result<()> {
    let Some(expected) = checksum_for(manifest, file) else {
        return Err(anyhow!(
            "{}", tx!("{file} is not in {CHECKSUMS_ASSET}: the release does not vouch for that binary", "{file} no está en {CHECKSUMS_ASSET}: la release no acredita ese binario"
        )));
    };
    let actual = sha256_hex(bytes);
    if actual != expected {
        return Err(anyhow!(
            "{}", tx!("sha256 mismatch for {file}: expected {expected}, got {actual}", "el sha256 de {file} no coincide: esperaba {expected}, ha llegado {actual}"
        )));
    }
    Ok(())
}

/// Compare two versions the way a human would read them.
///
/// Tags may or may not carry a leading `v`, and `+build` never counts. With
/// equal numbers the suffix decides, as semver does: `beta.2` is newer than
/// `beta.1`, and the finished version is newer than both.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let parse = |raw: &str| -> (Vec<u64>, String) {
        let raw = raw.trim().trim_start_matches(['v', 'V']);
        let raw = raw.split('+').next().unwrap_or("");
        let (numbers, suffix) = raw.split_once('-').unwrap_or((raw, ""));
        (
            numbers
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect(),
            suffix.to_string(),
        )
    };
    let (left, left_suffix) = parse(left);
    let (right, right_suffix) = parse(right);
    let width = left.len().max(right.len());
    for index in 0..width {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    compare_suffixes(&left_suffix, &right_suffix)
}

/// `beta.2` against `beta.10` against nothing at all, which wins: no suffix is
/// the finished version.
fn compare_suffixes(left: &str, right: &str) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        let order = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(a), Ok(b)) => a.cmp(&b),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => a.cmp(b),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Whether this build is a beta, and so wants to hear about betas.
fn is_prerelease(version: &str) -> bool {
    version.split('+').next().unwrap_or("").contains('-')
}

/// Read the latest release and say whether it beats `current`.
///
/// A finished version is only offered finished versions. A beta is offered the
/// newest of everything published, betas included, so it is never stranded.
pub async fn check(current: &str) -> UpdateStatus {
    match fetch_latest(is_prerelease(current)).await {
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
            reason: tx!("{} has no published releases yet.", "{} todavía no tiene releases publicadas.", repo()),
        },
        Err(error) => UpdateStatus::Unknown {
            reason: error.to_string(),
        },
    }
}

async fn fetch_latest(betas: bool) -> Result<Option<Release>> {
    // GitHub leaves pre-releases out of `latest`; the plain list has them.
    let which = if betas { "?per_page=30" } else { "/latest" };
    let url = format!("https://api.github.com/repos/{}/releases{which}", repo());
    let client = reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .user_agent(format!("blazer/{}", crate::cli::version_number()))
        .default_headers(default_headers())
        .build()
        .context(pick("could not prepare the HTTP client", "no se pudo preparar el cliente HTTP"))?;

    let response = client.get(&url).send().await.context(pick("no answer", "sin respuesta"))?;

    // A repository with no releases answers 404, which is not an error worth
    // shouting about — it is simply the state Blazer is in before its first
    // release, and the caller renders it as such.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(anyhow!("{}", tx!("GitHub answered {}", "GitHub respondió {}", response.status())));
    }

    let body: serde_json::Value = response.json().await.context(pick("unreadable answer", "respuesta ilegible"))?;
    match body.as_array() {
        Some(list) => newest_published(list).map(release_from).transpose(),
        None => release_from(&body).map(Some),
    }
}

/// The highest version in GitHub's list. Drafts are not published: GitHub shows
/// them to whoever can write in the repository.
fn newest_published(list: &[serde_json::Value]) -> Option<&serde_json::Value> {
    let tag = |release: &serde_json::Value| {
        release["tag_name"].as_str().unwrap_or_default().to_string()
    };
    list.iter()
        .filter(|release| !release["draft"].as_bool().unwrap_or(false))
        .filter(|release| !tag(release).is_empty())
        .max_by(|a, b| compare_versions(&tag(a), &tag(b)))
}

fn release_from(body: &serde_json::Value) -> Result<Release> {
    let version = body
        .get("tag_name")
        .and_then(|value| value.as_str())
        .ok_or_else(|| anyhow!("{}", tx!("the release has no tag_name", "la release no trae tag_name")))?
        .to_string();

    let wanted = asset_name();
    let binary_url = asset_url(body, &wanted);
    let checksums_url = asset_url(body, CHECKSUMS_ASSET);

    let notes_url = body
        .get("html_url")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();

    Ok(Release {
        version,
        asset_url: binary_url,
        checksums_url,
        notes_url,
    })
}

/// The download URL of the asset called `wanted`, if the release carries it.
fn asset_url(body: &serde_json::Value, wanted: &str) -> Option<String> {
    body.get("assets")
        .and_then(|value| value.as_array())
        .and_then(|assets| {
            assets.iter().find_map(|asset| {
                let name = asset.get("name")?.as_str()?;
                (name == wanted)
                    .then(|| asset.get("browser_download_url")?.as_str())
                    .flatten()
                    .map(str::to_string)
            })
        })
}

/// Download `release` and put it where this binary is running from.
///
/// The swap is a RENAME, never a copy over the top. Linux refuses to write
/// into a file that is currently executing (`ETXTBSY`) — we hit exactly that
/// installing a build while the interface was open — but it is perfectly happy
/// to replace a directory entry. The running process keeps the old inode and
/// the next launch gets the new one, so an update never corrupts a session
/// that is already open. Windows does refuse to replace a running image, which
/// is why the swap has a second step there; [`swap_into_place`] is the only
/// place that knows.
///
/// The download lands next to the target rather than in `/tmp` so the rename
/// stays inside one filesystem; across filesystems it would fall back to a
/// copy and bring the whole problem back.
///
/// The bytes are checked against the release's `SHA256SUMS` before anything is
/// written: an update is the one moment the program replaces itself, and a
/// download that is not the published file must never become the binary that
/// has no way to run `blazer update` again.
pub async fn install(release: &Release) -> Result<PathBuf> {
    let Some(url) = release.asset_url.as_deref() else {
        return Err(anyhow!(
            "{}", tx!("the release {} has no binary for {}", "la release {} no trae un binario para {}",
            release.version,
            asset_name()
        )));
    };

    // No manifest, no install. The release always ships one; a release without
    // it is either not ours or older than this rule, and either way there is no
    // way to tell a good download from a mangled one.
    let Some(checksums_url) = release.checksums_url.as_deref() else {
        return Err(anyhow!(
            "{}", tx!("the release {} has no {CHECKSUMS_ASSET}; a binary that cannot be checked is not installed", "la release {} no trae {CHECKSUMS_ASSET}; no instalo un binario que no puedo comprobar",
            release.version
        )));
    };

    let target = std::env::current_exe().context(pick("could not tell where this program is running from", "no sé desde dónde me estoy ejecutando"))?;
    let directory = target
        .parent()
        .ok_or_else(|| anyhow!("{}", tx!("the binary is not inside any folder", "el binario no está dentro de ninguna carpeta")))?;

    let client = reqwest::Client::builder()
        .user_agent(format!("blazer/{}", crate::cli::version_number()))
        .default_headers(default_headers())
        .build()?;
    let bytes = client
        .get(url)
        .send()
        .await
        .context(pick("could not download it", "no se pudo descargar"))?
        .error_for_status()
        .context(pick("the download failed", "la descarga falló"))?
        .bytes()
        .await
        .context(pick("the download was cut short", "la descarga se cortó"))?;

    // An empty or tiny file means the download failed in a way the HTTP status
    // did not report. Swapping it in would leave the user with no working
    // binary and no way to run `blazer update` to fix it.
    if bytes.len() < 1024 {
        return Err(anyhow!(
            "{}", tx!("the download is only {} bytes; it does not look like a binary", "la descarga son solo {} bytes; no parece un binario",
            bytes.len()
        )));
    }

    let manifest = client
        .get(checksums_url)
        .send()
        .await
        .context(pick("could not download the checksum list", "no se pudo descargar la lista de checksums"))?
        .error_for_status()
        .context(pick("the checksum list is not there", "la lista de checksums no está"))?
        .text()
        .await
        .context(pick("the checksum list arrived cut short", "la lista de checksums llegó cortada"))?;
    verify_download(&asset_name(), &bytes, &manifest)?;

    let staged = directory.join(format!(".blazer-update-{}", std::process::id()));
    std::fs::write(&staged, &bytes)
        .with_context(|| tx!("could not write to {}", "no se pudo escribir en {}", staged.display()))?;
    make_executable(&staged)?;

    swap_into_place(&staged, &target)?;

    Ok(target)
}

/// Put the staged binary where the running one is.
///
/// A rename is enough everywhere except Windows, which keeps the image of a
/// running program open and refuses to replace it. It does allow moving *that
/// file itself* aside, so the swap is a dance there: the old binary becomes
/// `blazer.old-<pid>.exe` — locked until this process ends, which is why it
/// cannot simply be deleted — and the new one takes its name.
/// [`sweep_old_executables`] deletes those leftovers at the next start.
fn swap_into_place(staged: &Path, target: &Path) -> Result<Option<PathBuf>> {
    let refusal = match std::fs::rename(staged, target) {
        Ok(()) => return Ok(None),
        Err(error) => error,
    };
    if !cfg!(windows) {
        return Err(refusal).with_context(|| {
            tx!("could not put the new binary in {} (it stays in {})", "no se pudo poner el binario nuevo en {} (se queda en {})",
                target.display(),
                staged.display()
            )
        });
    }

    let leftover = old_executable_sibling(target, std::process::id());
    std::fs::rename(target, &leftover).with_context(|| {
        tx!("could not move {} aside ({refusal}); the new binary stays in {}", "no se pudo apartar {} ({refusal}); el binario nuevo se queda en {}",
            target.display(),
            staged.display()
        )
    })?;
    std::fs::rename(staged, target).with_context(|| {
        tx!("could not put the new binary in {} (it stays in {}; the old one is in {})", "no se pudo poner el binario nuevo en {} (se queda en {}; el viejo está en {})",
            target.display(),
            staged.display(),
            leftover.display()
        )
    })?;
    Ok(Some(leftover))
}

/// Where the binary being replaced is moved to on Windows.
///
/// Named so [`old_executable_paths`] sees it: the updater and the sweep are one
/// rule, and a name only one of them knows is a file left in the folder for
/// good.
fn old_executable_sibling(target: &Path, pid: u32) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "blazer".into());
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) => (stem.to_string(), format!(".{extension}")),
        None => (name, String::new()),
    };
    target.with_file_name(format!("{stem}.old-{pid}{extension}"))
}

/// `blazer update` / `blazer update --check`.
pub async fn run_cli(check_only: bool) -> Result<()> {
    let paint = crate::cli::Paint::new();
    let current = crate::cli::version_number();

    print!("{}", crate::cli::banner(&paint));
    println!("{}", paint.dim(&tx!("Checking {}…", "Mirando {}…", repo())));
    match check(current).await {
        UpdateStatus::UpToDate { current } => {
            println!("{}", tx!("{} blazer {} is the latest.", "{} blazer {} es la última.", paint.good("✓"), current));
            Ok(())
        }
        UpdateStatus::Unknown { reason } => {
            // Not an error exit: "there is nothing published yet" is the
            // expected answer until the first release, and a non-zero status
            // would make every wrapper script think the update broke.
            println!("{} {}", paint.warn("·"), reason);
            println!("  {}", paint.dim(&tx!("You have {current}.", "Estás en la {current}.")));
            Ok(())
        }
        UpdateStatus::Available(release) => {
            println!(
                "{}", tx!("{} {} is available (you have {}).", "{} hay una {} (tienes la {}).",
                paint.brand("↑"),
                paint.bold(&release.version),
                current
            ));
            if !release.notes_url.is_empty() {
                println!("  {}", paint.dim(&release.notes_url));
            }
            if check_only {
                println!(
                    "  {}",
                    paint.dim(pick("Run \"blazer update\" to install it.", "Ejecuta «blazer update» para instalarla."))
                );
                return Ok(());
            }
            let path = install(&release).await?;
            println!("{}", tx!("{} installed in {}.", "{} instalada en {}.", paint.good("✓"), path.display()));
            println!(
                "  {}",
                paint.dim(pick("If Blazer was open, close it and open it again.", "Si tenías Blazer abierto, ciérralo y vuelve a abrirlo."))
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
/// Windows refuses to replace the image of a program that is running, so
/// [`swap_into_place`] moves the old binary to `blazer.old-<pid>.exe` and
/// renames the new one into its place; that file stays locked until the process
/// that was running it ends. `exe_name` is the running executable's own name,
/// so `blazer.exe` matches exactly those leftovers — `blazer.old.exe`,
/// `blazer.old-4242.exe` and friends — and nothing else in the folder.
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
    fn a_suffix_only_decides_between_equal_numbers() {
        assert_eq!(compare_versions("0.2.0-rc1", "0.1.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0+build7", "0.1.0"), Ordering::Equal);
        assert_eq!(compare_versions("v0.1.0-beta.1", "0.1.0-beta.1"), Ordering::Equal);
        assert_eq!(compare_versions("0.1.0-beta.2", "0.1.0-beta.1"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0-beta.10", "0.1.0-beta.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0", "0.1.0-beta.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.0-beta.9", "0.1.0"), Ordering::Less);
    }

    /// Without this, a beta would answer "nothing published yet" for ever:
    /// GitHub leaves pre-releases out of the address the updater asked.
    #[test]
    fn a_beta_is_offered_the_newest_published_one_and_never_a_draft() {
        assert!(is_prerelease("0.1.0-beta.1"));
        assert!(!is_prerelease("0.1.0+a-b"));
        let list = serde_json::json!([
            {"tag_name": "v0.3.0-beta.1", "draft": true},
            {"tag_name": "v0.1.0-beta.9", "draft": false},
            {"tag_name": "v0.1.0-beta.10", "draft": false, "html_url": "x"},
            {"draft": false}
        ]);
        let newest = newest_published(list.as_array().unwrap()).unwrap();
        assert_eq!(release_from(newest).unwrap().version, "v0.1.0-beta.10");
        assert!(newest_published(&[]).is_none());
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

    /// One repository, one name. `install.sh` and `install.ps1` read
    /// `BLAZER_REPO`; `blazer update` read `BLAZER_UPDATE_REPO`, so a fork that
    /// set the first one installed from the fork and then watched for releases
    /// of the original. The old name is still read, because a shell may already
    /// carry it, but the name the installers read is the one that decides.
    #[test]
    fn the_repository_is_one_name_for_the_installers_and_the_updater() {
        // Not asserting on the default while the environment may carry one:
        // what matters is which name wins.
        std::env::remove_var("BLAZER_UPDATE_REPO");
        std::env::set_var("BLAZER_REPO", "un/fork");
        assert_eq!(
            repo(),
            "un/fork",
            "el nombre que leen los instaladores no llega al actualizador"
        );

        // The name this function used on its own for a while still works.
        std::env::remove_var("BLAZER_REPO");
        std::env::set_var("BLAZER_UPDATE_REPO", "viejo/fork");
        assert_eq!(repo(), "viejo/fork");

        // With both in the environment, the one the installers read wins.
        std::env::set_var("BLAZER_REPO", "un/fork");
        assert_eq!(repo(), "un/fork");

        // A variable set to nothing is not a repository: it would build
        // `/repos//releases/latest`, which answers 404 like "nothing published".
        std::env::remove_var("BLAZER_UPDATE_REPO");
        std::env::set_var("BLAZER_REPO", "   ");
        assert_eq!(repo(), DEFAULT_REPO);

        std::env::remove_var("BLAZER_REPO");
    }

    /// The public channel needs no credentials; a private repository answers
    /// 404 without one, which reads exactly like "there is nothing published".
    /// The token comes from the environment and from nowhere else.
    #[test]
    fn a_token_is_sent_only_when_the_environment_has_one() {
        use reqwest::header::AUTHORIZATION;

        std::env::set_var("BLAZER_GITHUB_TOKEN", "  secreto  ");
        assert_eq!(github_token().as_deref(), Some("secreto"));
        assert_eq!(
            default_headers().get(AUTHORIZATION).unwrap(),
            "Bearer secreto"
        );

        std::env::set_var("BLAZER_GITHUB_TOKEN", "   ");
        assert_eq!(github_token(), None);
        assert!(default_headers().get(AUTHORIZATION).is_none());

        std::env::remove_var("BLAZER_GITHUB_TOKEN");
        assert!(default_headers().get(AUTHORIZATION).is_none());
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

    // ---- the contract with the release -----------------------------------

    /// The release workflow uploads exactly these files, and every surface that
    /// installs them has to agree: the updater, the shell installer and the
    /// PowerShell installer. They are three languages and none of them can call
    /// the other, so the agreement is checked here, reading the three files.
    ///
    /// A name that only exists in one of them is a release nobody can install,
    /// and it would show up as a 404 on a user's machine rather than in CI.
    #[test]
    fn the_asset_names_agree_with_the_release_and_the_install_scripts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |file: &str| {
            let path = root.join(file);
            std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("no puedo leer {}: {error}", path.display()))
        };

        let workflow = read(".github/workflows/release.yml");
        let shell = read("install.sh");
        let powershell = read("install.ps1");

        let published = asset_names_in(&workflow);
        assert!(
            !published.is_empty(),
            "el workflow no nombra ningún binario que publicar"
        );

        // Every published name has to be asked for by the script of its own
        // platform: Windows by the PowerShell one, everything else by `install.sh`.
        for name in &published {
            let script = if name.starts_with("blazer-windows-") {
                &powershell
            } else {
                &shell
            };
            assert!(
                asset_names_in(script).contains(name),
                "la release publica {name} y el instalador no lo pide"
            );
        }

        // And nothing may name a binary this binary would never ask for.
        for name in asset_names_in(&workflow)
            .into_iter()
            .chain(asset_names_in(&shell))
            .chain(asset_names_in(&powershell))
        {
            let producible = ["linux", "macos", "windows"]
                .iter()
                .flat_map(|os| ["x86_64", "aarch64"].map(|arch| (*os, arch)))
                .any(|(os, arch)| asset_name_for(os, arch) == name);
            assert!(producible, "{name} no es un nombre que produzca asset_name_for");
        }

        // One checksum manifest, one name, read by all three.
        for (file, text) in [
            (".github/workflows/release.yml", &workflow),
            ("install.sh", &shell),
            ("install.ps1", &powershell),
        ] {
            assert!(text.contains(CHECKSUMS_ASSET), "{file} no nombra {CHECKSUMS_ASSET}");
        }
    }

    /// Installing again has to be safe on both platforms, and "safe" is one
    /// rule: the new file is prepared beside the target and renamed over it, so
    /// a run that dies halfway never leaves half a program where the working
    /// one was. `install.sh` does that (`.blazer.new.$$` and `mv -f`); the
    /// PowerShell one used to copy straight onto `blazer.exe`, and no reader of
    /// the script could tell. It is a rule about the text of two scripts, so it
    /// is read here.
    #[test]
    fn both_installers_stage_beside_the_target_instead_of_writing_over_it() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let shell = std::fs::read_to_string(root.join("install.sh")).unwrap();
        let powershell = std::fs::read_to_string(root.join("install.ps1")).unwrap();

        assert!(
            shell.contains(".blazer.new.") && shell.contains("mv -f"),
            "install.sh dejó de preparar el binario al lado y renombrarlo"
        );

        // `Copy-Item` sobre `$target` escribe mientras copia: si falla a mitad,
        // el `blazer.exe` que funcionaba ya no está. Solo un rename puede tocar
        // el binario instalado.
        for (number, line) in powershell.lines().enumerate() {
            if line.contains("Copy-Item") && line.contains("$target") {
                panic!(
                    "install.ps1 escribe sobre $target con Copy-Item (línea {}): {line}",
                    number + 1
                );
            }
        }
        assert!(
            powershell.contains("Move-Item"),
            "install.ps1 no renombra el fichero preparado sobre el destino"
        );
    }

    /// The fallback the updater needs on Windows — move the running binary
    /// aside, put the new one where it was — leaves a file in the user's
    /// folder, and `sweep_old_executables` is what deletes it at the next
    /// start. A name the updater makes and the sweep cannot see is a file that
    /// stays there forever, so the two are checked together.
    #[test]
    fn the_leftover_the_updater_makes_is_one_the_sweep_finds() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("blazer.exe");
        std::fs::write(&target, b"el que estaba").unwrap();

        let leftover = old_executable_sibling(&target, 4242);
        assert_eq!(leftover.file_name().unwrap(), "blazer.old-4242.exe");
        std::fs::write(&leftover, b"el que estaba").unwrap();

        let swept = old_executable_paths(dir.path(), "blazer.exe");
        assert!(swept.contains(&leftover), "{swept:?} no incluye {leftover:?}");
    }

    /// And the swap itself: the staged file ends up as the binary, whatever the
    /// system allows, and on the platforms where one rename is enough it says
    /// it moved nothing aside.
    #[test]
    fn the_staged_binary_takes_the_place_of_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("blazer");
        std::fs::write(&target, b"el viejo").unwrap();
        let staged = dir.path().join(".blazer-update-1");
        std::fs::write(&staged, b"el nuevo").unwrap();

        let leftover = swap_into_place(&staged, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"el nuevo");
        assert!(!staged.exists());
        if !cfg!(windows) {
            assert!(leftover.is_none());
        }
    }

    /// Windows is the platform this repository ships a binary for and never
    /// tests: `release.yml` builds `blazer-windows-x86_64.exe` at tag time and
    /// no suite runs there, so a Windows-only mistake reached a release with
    /// nobody having run it. The job that fixes that has one rule to keep —
    /// this repository is public, and a public repository never runs on our own
    /// machines, because a pull request would execute somebody else's code on a
    /// personal computer. GitHub's `windows-latest` only.
    #[test]
    fn the_windows_tests_run_on_githubs_runners_and_never_on_ours() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = root.join(".github/workflows/windows-tests.yml");
        let workflow = std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!("no hay pruebas de Windows en CI ({}): {error}", path.display())
        });

        assert!(
            workflow.contains("windows-latest"),
            "el workflow de Windows no pide windows-latest"
        );
        assert!(
            !workflow.contains("self-hosted"),
            "el workflow de Windows pide un runner propio; el repositorio es público y \
             nunca corre en nuestras máquinas"
        );
        // A workflow that runs nothing is a green tick nobody earned.
        assert!(
            workflow.contains("cargo test"),
            "el workflow de Windows no ejecuta ninguna suite"
        );
    }

    /// `asset_name_for` and `asset_name` are one rule: the platform pairs the
    /// release builds must give the names the release says it gives.
    #[test]
    fn the_names_follow_one_rule() {
        assert_eq!(asset_name_for("linux", "x86_64"), "blazer-linux-x86_64");
        assert_eq!(
            asset_name_for("windows", "x86_64"),
            "blazer-windows-x86_64.exe"
        );
        // The updater calls the platform `macos`; the asset says `darwin`.
        assert_eq!(asset_name_for("macos", "aarch64"), "blazer-darwin-aarch64");
        assert_eq!(asset_name(), asset_name_for(std::env::consts::OS, std::env::consts::ARCH));
    }

    /// `SHA256SUMS` is written by `sha256sum` (two spaces) and by our PowerShell
    /// job and by `shasum` (space and a star). Reading only one of them would
    /// make the check pass on Linux and fail on Windows, or the other way round.
    #[test]
    fn the_checksum_manifest_is_read_the_way_the_tools_write_it() {
        let first = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let second = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        let manifest = format!(
            "{first}  blazer-linux-x86_64\n{second} *blazer-windows-x86_64.exe\n\n"
        );

        assert_eq!(
            checksum_for(&manifest, "blazer-linux-x86_64").as_deref(),
            Some(first)
        );
        assert_eq!(
            checksum_for(&manifest, "blazer-windows-x86_64.exe").as_deref(),
            Some(second)
        );
        assert_eq!(checksum_for(&manifest, "blazer-darwin-aarch64"), None);
        // A line somebody truncated is not a checksum.
        assert_eq!(checksum_for("abc  blazer-linux-x86_64\n", "blazer-linux-x86_64"), None);
    }

    /// The whole point of the manifest: a download that is not the published
    /// binary never reaches the user's disk. `install` refuses before the rename.
    #[test]
    fn a_binary_that_does_not_match_its_checksum_is_refused() {
        let bytes = b"esto no es el binario que el manifiesto describe";
        let manifest = format!("{}  blazer-linux-x86_64\n", "0".repeat(64));

        let error = verify_download("blazer-linux-x86_64", bytes, &manifest)
            .expect_err("un sha256 que no coincide no puede instalarse");
        assert!(error.to_string().contains("sha256"), "{error}");

        // The same bytes, with their real hash, go through.
        let honest = format!(
            "{}  blazer-linux-x86_64\n",
            sha256_hex(bytes)
        );
        verify_download("blazer-linux-x86_64", bytes, &honest).unwrap();

        // And an asset the manifest does not mention is not vouched for.
        let error = verify_download("blazer-darwin-aarch64", bytes, &honest)
            .expect_err("un asset sin línea en el manifiesto no está verificado");
        assert!(error.to_string().contains("blazer-darwin-aarch64"), "{error}");
    }

    /// The names a file says out loud: `blazer-<something>-<something>`, with an
    /// optional extension. Deliberately not a regex: the three files are YAML,
    /// shell and PowerShell, and the only thing that matters is that the same
    /// literal appears in each.
    fn asset_names_in(text: &str) -> std::collections::BTreeSet<String> {
        let mut names = std::collections::BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find("blazer-") {
            rest = &rest[start..];
            let end = rest
                .find(|character: char| {
                    !(character.is_ascii_alphanumeric()
                        || character == '-'
                        || character == '.'
                        || character == '_')
                })
                .unwrap_or(rest.len());
            let candidate = &rest[..end];
            let parts = candidate
                .trim_start_matches("blazer-")
                .split('-')
                .filter(|part| !part.is_empty())
                .count();
            if parts == 2 {
                names.insert(candidate.to_string());
            }
            rest = &rest[end..];
        }
        names
    }
}

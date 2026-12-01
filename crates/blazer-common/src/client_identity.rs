//! Who a long-lived API key belongs to, written into its label.
//!
//! Every `/login` mints a key, and every one used to be called `tui`. Log in
//! from two machines and the server's key list shows two identical rows, with
//! no way to tell which one to revoke. The label now names the surface, the
//! machine and this particular install: `tui-archlinux-3f9a1c`.
//!
//! The hostname alone is not enough. Distributions ship a default one — the
//! laptop this was written on is called `archlinux`, like a large share of Arch
//! installs — so the install id is what actually tells two machines apart. The
//! hostname is there for the person reading the list.

use std::path::Path;

/// File under the Blazer home that holds this install's id.
const INSTALL_ID_FILE: &str = "install-id";

/// How much of the install id goes into the label. Six hex characters are 16
/// million values: plenty to tell apart the handful of machines one person logs
/// in from, short enough to read aloud.
const LABEL_ID_CHARS: usize = 6;

/// Hostnames get long (`Javiers-MacBook-Pro-2.local`). Past this they stop
/// helping and start pushing the id out of view in a narrow list.
const LABEL_HOST_CHARS: usize = 24;

/// Label for a key minted by `surface` (`tui`, `fenixpad`, …) on this machine.
pub fn client_key_label(surface: &str) -> String {
    let install_id = install_id();
    let hostname = machine_hostname().unwrap_or_default();
    compose_key_label(surface, &hostname, &install_id)
}

/// This installation's id (`~/.blazer/install-id`), created the first time it
/// is asked for. What tells two installs on the same machine apart — a copy a
/// TUI writes says which one wrote it.
pub fn install_id() -> String {
    crate::auth::home_dir()
        .map(|home| load_or_create_install_id(&home.join(".blazer")))
        .unwrap_or_default()
}

/// The label, from its three parts. Pure, so the format can be tested without
/// depending on the machine the tests run on. A part that comes out empty is
/// left out rather than leaving a dangling dash.
pub fn compose_key_label(surface: &str, hostname: &str, install_id: &str) -> String {
    let short_host = hostname.split('.').next().unwrap_or_default();
    let id: String = install_id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(LABEL_ID_CHARS)
        .collect::<String>()
        .to_ascii_lowercase();
    [
        label_part(surface, usize::MAX),
        label_part(short_host, LABEL_HOST_CHARS),
        id,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("-")
}

/// Lowercase ASCII words joined by single dashes: what is left of `raw` once
/// anything that is not a letter or a digit is treated as a separator. An
/// apostrophe joins instead of splitting, so "Javiju's" reads "javijus".
fn label_part(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(c.to_ascii_lowercase());
        } else if c != '\'' && c != '’' {
            pending_dash = true;
        }
    }
    out.truncate(max_chars.min(out.len()));
    out.trim_end_matches('-').to_string()
}

/// This install's id, created the first time it is asked for and read back on
/// every call after. Kept in `<dir>/install-id`.
///
/// If the file cannot be written, the id still comes back — it just will not
/// survive to the next login. A slightly worse label beats a failed login.
pub fn load_or_create_install_id(dir: &Path) -> String {
    let path = dir.join(INSTALL_ID_FILE);
    if let Some(id) = read_install_id(&path) {
        return id;
    }
    let fresh = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(dir);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut file) => {
            use std::io::Write;
            let _ = writeln!(file, "{fresh}");
            fresh
        }
        // Either another Blazer starting at the same instant created it first —
        // then use theirs, so both agree — or it is the damaged file that
        // `read_install_id` just rejected, and it gets replaced.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(id) = read_install_id(&path) {
                return id;
            }
            let _ = std::fs::write(&path, format!("{fresh}\n"));
            fresh
        }
        Err(_) => fresh,
    }
}

/// The stored id, if the file holds something usable as one.
fn read_install_id(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let id = raw.trim();
    (id.chars().filter(char::is_ascii_hexdigit).count() >= LABEL_ID_CHARS).then(|| id.to_string())
}

/// This machine's name, short enough to read in a list: "workstation", "portatil".
///
/// The same value the key label uses, exposed because the remote session list
/// says where the work actually is, and a session that does not say which
/// computer it runs on is a session nobody can place.
pub fn machine_name() -> String {
    machine_hostname()
        .map(|name| name.split('.').next().unwrap_or_default().to_string())
        .unwrap_or_default()
}

/// This machine's name, from the most reliable source each platform has.
///
/// Not `$HOSTNAME`: that is a bash variable, and zsh — the default shell on
/// macOS and on the machine this was written on — does not set it.
pub fn machine_hostname() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is valid for writes of its full length, and
        // `gethostname` writes at most `buf.len()` bytes into it.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(name) = std::str::from_utf8(&buf[..end]) {
                if !name.trim().is_empty() {
                    return Some(name.trim().to_string());
                }
            }
        }
    }
    // Windows always sets COMPUTERNAME.
    if let Some(name) = std::env::var("COMPUTERNAME")
        .ok()
        .filter(|n| !n.trim().is_empty())
    {
        return Some(name);
    }
    // macOS and the BSDs: no libc dependency there, but `hostname` always is.
    // Runs once per login, so the process spawn does not matter.
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3f9a1c8e-5b2d-4e71-9a0c-6d2f8b1e4a37";

    #[test]
    fn the_label_names_the_surface_the_machine_and_the_install() {
        assert_eq!(
            compose_key_label("tui", "archlinux", ID),
            "tui-archlinux-3f9a1c"
        );
    }

    /// The reason the id exists: two Arch laptops both called `archlinux`.
    #[test]
    fn two_machines_with_the_same_default_hostname_still_get_different_labels() {
        let first = compose_key_label("tui", "archlinux", ID);
        let second = compose_key_label("tui", "archlinux", "a0b1c2d3-0000-4000-8000-000000000000");
        assert_ne!(first, second);
    }

    #[test]
    fn the_surface_tells_apart_two_apps_on_the_same_machine() {
        assert_ne!(
            compose_key_label("tui", "archlinux", ID),
            compose_key_label("fenixpad", "archlinux", ID)
        );
    }

    /// A macOS default. The label ends up in a list and in logs, so it is kept
    /// to lowercase words joined by dashes.
    #[test]
    fn a_hostname_with_spaces_and_punctuation_becomes_readable_dashes() {
        assert_eq!(
            compose_key_label("tui", "Javiju's MacBook Pro", ID),
            "tui-javijus-macbook-pro-3f9a1c"
        );
    }

    /// What `gethostname` actually returns on a Mac. The domain part says
    /// nothing about which machine it is.
    #[test]
    fn only_the_first_part_of_a_dotted_hostname_is_kept() {
        assert_eq!(
            compose_key_label("tui", "Javijus-MacBook-Pro.local", ID),
            "tui-javijus-macbook-pro-3f9a1c"
        );
    }

    #[test]
    fn a_long_hostname_is_cut_so_the_id_stays_in_view() {
        let label = compose_key_label("tui", &"a".repeat(80), ID);
        assert!(label.ends_with("-3f9a1c"), "{label}");
        assert!(
            label.len() <= "tui-".len() + LABEL_HOST_CHARS + "-3f9a1c".len(),
            "{label}"
        );
    }

    /// No usable hostname: say nothing about it rather than invent one.
    #[test]
    fn with_no_usable_hostname_the_label_is_surface_and_id() {
        assert_eq!(compose_key_label("tui", "", ID), "tui-3f9a1c");
        assert_eq!(compose_key_label("tui", "...", ID), "tui-3f9a1c");
    }

    #[test]
    fn the_install_id_is_created_once_and_then_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = load_or_create_install_id(dir.path());
        let second = load_or_create_install_id(dir.path());
        assert_eq!(first, second);
        assert!(dir.path().join(INSTALL_ID_FILE).exists());
    }

    #[test]
    fn two_installs_get_different_ids() {
        let a = tempfile::tempdir().expect("tempdir");
        let b = tempfile::tempdir().expect("tempdir");
        assert_ne!(
            load_or_create_install_id(a.path()),
            load_or_create_install_id(b.path())
        );
    }

    /// An emptied or hand-edited file must not produce a label ending in `-`.
    #[test]
    fn a_damaged_install_id_file_is_replaced_by_a_fresh_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(INSTALL_ID_FILE), "   \n").expect("write");
        let id = load_or_create_install_id(dir.path());
        assert!(
            id.chars().filter(|c| c.is_ascii_hexdigit()).count() >= LABEL_ID_CHARS,
            "{id}"
        );
        assert_eq!(id, load_or_create_install_id(dir.path()), "and it sticks");
    }
}

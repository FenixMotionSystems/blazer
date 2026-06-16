// Client-side session-sync transfer: build a `.tar.zst` bundle of local sessions
// to PUSH to the server's slug remote, and extract a bundle PULLED from it into
// the local session store. Mirrors the server's bundle format
// (`<session-id>/conversation.jsonl` + `assets/...`) and the same Zip-Slip /
// decompressed-size guards, since a pulled bundle is attacker-influenced input.

use std::collections::BTreeSet;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path};

use anyhow::{bail, Context, Result};

/// Cap on total decompressed bytes when extracting a pulled bundle (zstd-bomb
/// guard) — generous for jsonl + assets.
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;

/// A bundle entry is safe to unpack under the sessions dir when it is relative,
/// free of `..`/root/prefix components, and rooted at a valid session id.
fn is_safe_entry(entry_path: &Path) -> bool {
    let mut components = entry_path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return false;
    };
    if entry_path.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return false;
    }
    blazer_core::is_safe_session_id(&first.to_string_lossy())
}

/// Build a `.tar.zst` bundle of the given local sessions (each as `<id>/...`).
/// Unknown ids and non-directories are skipped. Returns the compressed bytes.
pub fn build_bundle(sessions_dir: &Path, ids: &[String]) -> Result<Vec<u8>> {
    use tar::Builder;
    use zstd::stream::write::Encoder;

    let buf = Vec::new();
    let mut encoder = Encoder::new(buf, 3)?;
    {
        let mut tar = Builder::new(&mut encoder);
        for id in ids {
            if !blazer_core::is_safe_session_id(id) {
                continue;
            }
            let dir = sessions_dir.join(id);
            if !dir.is_dir() {
                continue;
            }
            append_dir_recursive(&mut tar, &dir, sessions_dir)?;
        }
        tar.into_inner()?;
    }
    Ok(encoder.finish()?)
}

fn append_dir_recursive<W: Write>(
    tar: &mut tar::Builder<W>,
    dir: &Path,
    base: &Path,
) -> Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let rel = path.strip_prefix(base)?;
        if path.is_dir() {
            tar.append_dir(rel, &path)?;
            append_dir_recursive(tar, &path, base)?;
        } else {
            tar.append_path_with_name(&path, rel)?;
        }
    }
    Ok(())
}

/// Extract a pulled `.tar.zst` bundle into `sessions_dir`, returning the session
/// ids it contained. Validates every entry (Zip-Slip) and caps total bytes.
pub fn extract_bundle(sessions_dir: &Path, data: &[u8]) -> Result<Vec<String>> {
    use tar::Archive;
    use zstd::stream::read::Decoder;

    let decoder = Decoder::new(Cursor::new(data))?;
    let mut archive = Archive::new(decoder);

    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut total_written: u64 = 0;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?.to_path_buf();
        if !is_safe_entry(&entry_path) {
            bail!("unsafe archive entry: {}", entry_path.display());
        }
        if let Some(Component::Normal(first)) = entry_path.components().next() {
            ids.insert(first.to_string_lossy().into_owned());
        }
        let dest = sessions_dir.join(&entry_path);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&dest)?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let remaining = MAX_UNPACKED_BYTES.saturating_sub(total_written);
        let mut limited = entry.take(remaining + 1);
        let mut out = std::fs::File::create(&dest)?;
        let written = std::io::copy(&mut limited, &mut out)?;
        out.flush()?;
        total_written = total_written.saturating_add(written);
        if total_written > MAX_UNPACKED_BYTES {
            bail!("bundle exceeds the decompressed size limit");
        }
    }
    Ok(ids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn build_then_extract_roundtrips_with_assets() {
        let src = tempdir().unwrap();
        let src_dir = src.path();
        // Two local sessions, one with an asset.
        std::fs::create_dir_all(src_dir.join("sess-a/assets")).unwrap();
        std::fs::write(src_dir.join("sess-a/conversation.jsonl"), b"a\n").unwrap();
        std::fs::write(src_dir.join("sess-a/assets/x.png"), b"img").unwrap();
        std::fs::create_dir_all(src_dir.join("sess-b")).unwrap();
        std::fs::write(src_dir.join("sess-b/conversation.jsonl"), b"b\n").unwrap();

        // Selective build: only sess-a.
        let bundle = build_bundle(src_dir, &["sess-a".to_string()]).unwrap();

        let dst = tempdir().unwrap();
        let ids = extract_bundle(dst.path(), &bundle).unwrap();
        assert_eq!(ids, vec!["sess-a".to_string()]);
        assert_eq!(
            std::fs::read(dst.path().join("sess-a/conversation.jsonl")).unwrap(),
            b"a\n"
        );
        assert_eq!(
            std::fs::read(dst.path().join("sess-a/assets/x.png")).unwrap(),
            b"img"
        );
        assert!(!dst.path().join("sess-b").exists());
    }

    #[test]
    fn extract_rejects_unsafe_first_segment() {
        // A first segment that is not a valid session id must be rejected.
        use tar::{Builder, Header};
        use zstd::stream::write::Encoder;
        let buf = Vec::new();
        let mut enc = Encoder::new(buf, 1).unwrap();
        {
            let mut tar = Builder::new(&mut enc);
            let body = b"evil";
            let mut header = Header::new_gnu();
            header.set_path("bad id/conversation.jsonl").unwrap();
            header.set_size(body.len() as u64);
            header.set_cksum();
            tar.append(&header, &body[..]).unwrap();
            tar.finish().unwrap();
        }
        let bundle = enc.finish().unwrap();
        let dst = tempdir().unwrap();
        assert!(extract_bundle(dst.path(), &bundle).is_err());
    }
}

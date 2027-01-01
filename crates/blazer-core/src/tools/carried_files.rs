//! Files a server-side tool leaves behind, carried to the machine that asked.
//!
//! `web_fetch` saves a long page whole and answers with its first lines and a
//! path: «read it with read_file». In the web chat that works, because the
//! reader runs on the server too. A terminal interface connected to a server
//! got the same answer with a path of the SERVER's disk, and its `read_file`
//! runs on the person's machine: «Permission denied», and the page fetched
//! again and again (seen 01-01-2027 with a page about deadlines). The same
//! happened to every server tool that saves something: YouTube transcripts and
//! frames, files read from storage, Figma exports.
//!
//! So a caller that cannot open the server's files says so (`sendFiles`). The
//! server then gives that call a folder of its own, answers with what was left
//! in it and deletes it ([`take_from`]); the caller writes the files among its
//! own temporary ones and puts its own paths in the answer ([`land`]).

use std::path::{Path, PathBuf};

use base64::Engine as _;

/// Above this, a file stays behind and the answer says so. Everything travels
/// inside one JSON reply.
const MAX_TOTAL_BYTES: u64 = 24 * 1024 * 1024;
const MAX_FILES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CarriedFile {
    /// Where it was on the server, written exactly as the tool's answer has it.
    pub path: String,
    /// Base64. `None`: it did not fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// Every file under `dir`, and the folder is gone afterwards.
pub fn take_from(dir: &Path) -> Vec<CarriedFile> {
    let mut paths = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            // Of the entry itself: a link is neither followed nor carried.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                Ok(kind) if kind.is_file() => paths.push(entry.path()),
                _ => {}
            }
        }
    }
    paths.sort();
    let mut room = MAX_TOTAL_BYTES;
    let files = paths
        .into_iter()
        .enumerate()
        .map(|(index, path)| {
            let size = std::fs::metadata(&path).map_or(u64::MAX, |meta| meta.len());
            let content = (index < MAX_FILES && size <= room)
                .then(|| std::fs::read(&path).ok())
                .flatten()
                .map(|bytes| {
                    room = room.saturating_sub(bytes.len() as u64);
                    base64::engine::general_purpose::STANDARD.encode(bytes)
                });
            CarriedFile {
                path: path.display().to_string(),
                content,
            }
        })
        .collect();
    let _ = std::fs::remove_dir_all(dir);
    files
}

/// Write the files into `dir` and name them in `output` by where they are now.
///
/// Only the last part of the server's path is used, with a prefix of our own:
/// what the other side calls a file never decides where it is written.
pub fn land(output: String, files: &[CarriedFile], dir: &Path) -> String {
    let mut output = output;
    let mut lost = Vec::new();
    // The longest first, so a path that starts like another one is not cut.
    let mut files: Vec<&CarriedFile> = files.iter().collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.path.len()));
    for file in files {
        match write_one(file, dir) {
            Some(path) => output = output.replace(&file.path, &path.display().to_string()),
            None => lost.push(file.path.as_str()),
        }
    }
    if !lost.is_empty() {
        output.push_str(&format!(
            "\n\n[These files stayed on the server and cannot be read from here: {}]",
            lost.join(", ")
        ));
    }
    output
}

fn write_one(file: &CarriedFile, dir: &Path) -> Option<PathBuf> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(file.content.as_deref()?)
        .ok()?;
    let name = file.path.rsplit(['/', '\\']).next().unwrap_or_default();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let clean = |text: &str, most: usize| -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(most)
            .collect()
    };
    let prefix = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let mut name = format!("{prefix}-{}", clean(stem, 80));
    let extension = clean(extension, 8);
    if !extension.is_empty() {
        name = format!("{name}.{extension}");
    }
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_server_saved_is_read_on_this_machine() {
        let server = tempfile::tempdir().unwrap();
        let here = tempfile::tempdir().unwrap();
        let call = server.path().join("call");
        std::fs::create_dir_all(call.join("frames")).unwrap();
        let page = call.join("abc-page.md");
        let frame = call.join("frames").join("one.png");
        std::fs::write(&page, "línea 1\nlínea 200").unwrap();
        std::fs::write(&frame, [0u8, 159, 146, 150]).unwrap();
        let output = format!("saved to {}; path: {}", page.display(), frame.display());

        let files = take_from(&call);
        assert!(!call.exists(), "nothing is left on the server");
        let output = land(output, &files, here.path());

        assert!(!output.contains(&server.path().display().to_string()), "{output}");
        let paths: Vec<&str> = output
            .split([' ', ';'])
            .filter(|word| word.starts_with(&here.path().display().to_string()))
            .collect();
        assert_eq!(paths.len(), 2, "{output}");
        assert_eq!(std::fs::read_to_string(paths[0]).unwrap(), "línea 1\nlínea 200");
        assert_eq!(std::fs::read(paths[1]).unwrap(), [0u8, 159, 146, 150]);
        assert!(paths[1].ends_with("one.png"));
    }

    #[test]
    fn the_name_the_server_gives_never_decides_where_it_is_written() {
        let parent = tempfile::tempdir().unwrap();
        let here = parent.path().join("tmp");
        let file = |path: &str| CarriedFile {
            path: path.into(),
            content: Some(base64::engine::general_purpose::STANDARD.encode("x")),
        };
        land(
            String::new(),
            &[file("/a/../../.bashrc"), file("..\\..\\x.exe"), file("/a/.."), file("")],
            &here,
        );
        assert_eq!(std::fs::read_dir(&here).unwrap().count(), 4);
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_did_not_travel_is_said() {
        let here = tempfile::tempdir().unwrap();
        let big = CarriedFile { path: "/root/big.mp4".into(), content: None };
        let output = land("saved to /root/big.mp4".into(), &[big], here.path());
        assert!(output.contains("cannot be read from here: /root/big.mp4"), "{output}");
    }
}

//! Attachments that arrive from the web for a session that runs here (design
//! point 8: a photo from the phone).
//!
//! The browser cannot upload to the server and have the server hand the file to
//! the session: the session lives on this computer, and the server only relays
//! (`AGENTS.md`). So the file travels inside the order, as the same
//! `data:<mime>;name=<file>;base64,<payload>` string the web already produces
//! for the server's own chats, and this module puts it where the session keeps
//! its own attachments — `<session>/assets/user/` — from where the turn picks
//! it up like any other attachment.

use base64::Engine as _;

use blazer_common::llm::ImageAttachment;
use blazer_common::protocol::ChatAttachment;

use super::*;

/// Cap on one attachment that arrives from the web. A phone photo is a few
/// megabytes; past this it is a file the person should copy over another way,
/// and the order says so instead of stalling the turn.
pub(super) const MAX_REMOTE_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;

/// One attachment, decoded and ready for the disk.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DecodedAttachment {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl DecodedAttachment {
    pub(super) fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }
}

/// A file name that cannot climb out of the folder it lands in.
fn safe_name(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_matches('.');
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "adjunto".to_string()
    } else {
        cleaned
    }
}

/// `data:<mime>;name=<file>;base64,<payload>`. Pure, so the format — which the
/// web and the server already share — is pinned by a test.
pub(super) fn decode_data_url(raw: &str) -> std::result::Result<DecodedAttachment, String> {
    let (header, payload) = raw
        .split_once(',')
        .ok_or_else(|| "attachment is not a data URL".to_string())?;
    let mut mime_type = "application/octet-stream".to_string();
    let mut name = "adjunto".to_string();
    for part in header.split(';') {
        if let Some(mime) = part.strip_prefix("data:") {
            if !mime.trim().is_empty() {
                mime_type = mime.trim().to_string();
            }
        } else if let Some(given) = part.strip_prefix("name=") {
            name = safe_name(given);
        }
    }
    if payload.trim().is_empty() {
        return Err(format!("{name}: empty attachment"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|error| format!("{name}: unreadable attachment ({error})"))?;
    Ok(DecodedAttachment {
        name,
        mime_type,
        bytes,
    })
}

/// What an order from the web left in the session.
#[derive(Debug)]
pub(super) struct TakenAttachments {
    /// The attachments the transcript shows, in the order they arrived.
    pub saved: Vec<ChatAttachment>,
    /// Lines to append to the message: where the files that are not pictures
    /// ended up, since the model can only reach them by path.
    pub note: String,
}

impl App {
    /// Where this session keeps its own attachments: the same folder its own
    /// pasted images land in, so the copy, the archive and the delete see it.
    fn remote_assets_dir(&self, key: &str) -> std::path::PathBuf {
        let sessions_dir = self
            .remote_session_dir(key)
            .or_else(|| {
                self.sessions
                    .get(key)
                    .and_then(|session| session.session.as_ref())
                    .and_then(|entry| entry.project_dir.clone())
                    .filter(|dir| !dir.trim().is_empty())
                    .map(|dir| {
                        Self::sessions_dir_for_workspace(std::path::Path::new(&dir))
                    })
            })
            .unwrap_or_else(Self::local_sessions_dir);
        blazer_core::session_assets_dir(&sessions_dir, key)
    }

    /// Write the attachments that came with a message from the web into the
    /// session, and hand them to the turn. Images become ordinary pending
    /// images (the model sees them); every file also gets its path in the
    /// message, which is how the agent reaches anything that is not an image.
    pub(super) fn remote_take_attachments(
        &mut self,
        key: &str,
        attachments: &[String],
    ) -> std::result::Result<TakenAttachments, String> {
        if attachments.is_empty() {
            return Ok(TakenAttachments {
                saved: Vec::new(),
                note: String::new(),
            });
        }
        // The same folder a picture pasted here lands in: one place per
        // session for everything the person attached, wherever it came from.
        let dir = blazer_core::session_asset_dir(
            &self.remote_assets_dir(key),
            key,
            blazer_core::AssetKind::User,
        );
        std::fs::create_dir_all(&dir).map_err(|error| {
            i18n::t(
                &self.lang,
                "cmd-remote-attachment-failed",
                &[("error", &error.to_string())],
            )
            .to_string()
        })?;
        let mut saved = Vec::new();
        let mut note = String::new();
        for raw in attachments {
            let decoded = decode_data_url(raw)?;
            if decoded.bytes.len() > MAX_REMOTE_ATTACHMENT_BYTES {
                return Err(i18n::t(
                    &self.lang,
                    "cmd-remote-attachment-too-big",
                    &[
                        ("name", &decoded.name),
                        (
                            "limit",
                            &(MAX_REMOTE_ATTACHMENT_BYTES / (1024 * 1024)).to_string(),
                        ),
                    ],
                )
                .to_string());
            }
            let id = uuid::Uuid::new_v4().to_string();
            let stored = dir.join(format!("{id}-{}", decoded.name));
            std::fs::write(&stored, &decoded.bytes).map_err(|error| {
                i18n::t(
                    &self.lang,
                    "cmd-remote-attachment-failed",
                    &[("error", &error.to_string())],
                )
                .to_string()
            })?;
            let path = stored.display().to_string();
            if decoded.is_image() {
                if let Some(session) = self.sessions.get_mut(key) {
                    session.pending_images.push(ImageAttachment {
                        path: path.clone(),
                        mime_type: decoded.mime_type.clone(),
                    });
                }
            }
            saved.push(ChatAttachment {
                id,
                name: decoded.name.clone(),
                mime_type: Some(decoded.mime_type.clone()),
                kind: Some(if decoded.is_image() {
                    "image".to_string()
                } else {
                    "file".to_string()
                }),
                relative_path: Some(path.clone()),
                size_bytes: Some(decoded.bytes.len() as u64),
            });
            if !decoded.is_image() {
                note.push_str(&format!("\n\n📎 {}: {}", decoded.name, path));
            }
        }
        Ok(TakenAttachments { saved, note })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_url(name: &str, mime: &str, bytes: &[u8]) -> String {
        format!(
            "data:{mime};name={name};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    /// The format the web and the server already share, decoded here.
    #[test]
    fn a_data_url_gives_back_the_name_the_type_and_the_bytes() {
        let decoded = decode_data_url(&data_url("foto.png", "image/png", b"png")).expect("decoded");
        assert_eq!(decoded.name, "foto.png");
        assert_eq!(decoded.mime_type, "image/png");
        assert_eq!(decoded.bytes, b"png");
        assert!(decoded.is_image());

        let doc = decode_data_url(&data_url("notas.pdf", "application/pdf", b"%PDF"))
            .expect("decoded");
        assert_eq!(doc.mime_type, "application/pdf");
        assert!(!doc.is_image());

        assert!(decode_data_url("not a data url").is_err());
        assert!(decode_data_url("data:image/png;name=a.png;base64,").is_err());
    }

    /// A name from the other side of the wire must not climb out of the folder
    /// it is stored in.
    #[test]
    fn a_name_cannot_climb_out_of_the_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("..\\..\\windows\\x.dll"), "x.dll");
        assert_eq!(safe_name("   "), "adjunto");
        assert_eq!(safe_name("foto con espacios.png"), "foto con espacios.png");
    }

    /// A photo from the phone lands in the session's own assets, becomes a
    /// pending image, and the transcript says where it came from.
    #[test]
    fn an_image_from_the_web_lands_in_the_session_assets() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");

        let taken = app
            .remote_take_attachments(&key, &[data_url("foto.png", "image/png", b"png-bytes")])
            .expect("the attachment lands");

        assert_eq!(taken.saved.len(), 1);
        assert_eq!(taken.saved[0].name, "foto.png");
        assert_eq!(taken.saved[0].kind.as_deref(), Some("image"));
        assert!(taken.note.is_empty(), "an image needs no path in the text");

        let images = &app.sessions.get(&key).expect("the session").pending_images;
        assert_eq!(images.len(), 1, "the turn gets the image");
        assert_eq!(images[0].mime_type, "image/png");
        let path = std::path::PathBuf::from(&images[0].path);
        assert!(path.is_file(), "the file is on disk");
        assert!(
            path.components().any(|c| c.as_os_str() == "assets"),
            "inside the session's assets: {}",
            path.display()
        );
        assert_eq!(std::fs::read(&path).expect("read"), b"png-bytes");
        // What the model is told about this picture: the path the client wrote
        // it to. The core leaves a file that is already inside the session's
        // assets where it is (see `store_attachment_in_assets`).
        let note = blazer_core::agent::attachment_paths_note(images);
        assert!(
            note.contains(&format!("[Image 1] → {}", path.display())),
            "{note}"
        );
        assert!(note.contains("/assets/user/"), "{note}");

        // A document comes back with its path in the message, so the agent can
        // open it even though there is no picture to see.
        let taken = app
            .remote_take_attachments(&key, &[data_url("notas.pdf", "application/pdf", b"%PDF")])
            .expect("the document lands");
        assert_eq!(taken.saved[0].kind.as_deref(), Some("file"));
        assert!(taken.note.contains("notas.pdf"), "{}", taken.note);
        assert!(taken.note.contains("/assets/user/"), "{}", taken.note);
    }

    /// The cap is a cap: a file past it is refused with words that say which
    /// file and how big it may be, instead of quietly going missing.
    #[test]
    fn an_attachment_past_the_cap_is_refused_with_a_clear_message() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let key = app.active_session_id.clone().expect("a session");
        let huge = vec![0u8; MAX_REMOTE_ATTACHMENT_BYTES + 1];

        let error = app
            .remote_take_attachments(&key, &[data_url("video.mp4", "video/mp4", &huge)])
            .expect_err("past the cap");
        assert!(error.contains("video.mp4"), "{error}");
        assert!(error.contains("25"), "{error}");
        assert!(app.sessions.get(&key).expect("the session").pending_images.is_empty());
    }
}

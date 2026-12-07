//! Ctrl+click on a marker or a chip: the file, opened by the machine.
//!
//! The terminal never sees this click — a TUI keeps the mouse captured — so the
//! TUI answers it itself. What the click lands on is what the last frame left in
//! `open_regions`: the `[Image 1]` of the composer, the chips of a message, the
//! screenshot a tool left behind. The plain click keeps its old meaning (the
//! preview inside the TUI), and this file is the other half of that pair.
//!
//! Two things can be behind a path:
//!
//! * A file on this machine. It goes to the system's viewer in a process of its
//!   own ([`open_with::launch`]).
//! * A file that lives only on the server, in a session this TUI is reading
//!   through it. It comes down to the temporary folder first, and the copy is
//!   what opens — the TUI executes its own tools (see `main/AGENTS.md`), so the
//!   file has to be here to be opened here.
//!
//! When neither works the footer says why, in the person's language, for a few
//! seconds.

use std::path::Path;
use std::time::Duration;

use super::app_dictation::Tone;
use super::open_with;
use super::*;

/// How long the footer keeps saying why a file did not open.
const OPEN_NOTICE: Duration = Duration::from_secs(8);

impl App {
    /// Ctrl+click landed at `(x, y)`: open what is under it with the system's
    /// program. `false` when the click was not about a file at all, so the
    /// caller can go on treating it as the plain click it would have been.
    pub(super) fn open_with_system_at(&mut self, x: u16, y: u16) -> bool {
        // A modal covers the cells the regions were measured on, and a click
        // inside one already means something else (a row, a close).
        if self.modal.is_some() {
            return false;
        }
        let Some(region) = self
            .open_regions
            .iter()
            .rev()
            .find(|region| {
                x >= region.rect.x
                    && x < region.rect.x.saturating_add(region.rect.width)
                    && y >= region.rect.y
                    && y < region.rect.y.saturating_add(region.rect.height)
            })
            .cloned()
        else {
            return false;
        };
        self.open_path_with_system(&region.path);
        true
    }

    /// The file at `path`, in the machine's own program. Runs nothing through a
    /// shell and waits for nothing: the viewer is its own process.
    pub(super) fn open_path_with_system(&mut self, path: &str) {
        if Path::new(path).is_file() {
            if let Err(message) = open_with::launch(Path::new(path)) {
                self.say_open_failed(message);
            }
            return;
        }
        if self.fetch_server_attachment_then_open(path) {
            return;
        }
        let message = i18n::t(&self.lang, "open-file-missing", &[("path", &path)]).to_string();
        self.say_open_failed(message);
    }

    /// A session read through the server keeps its attachments there. Bring the
    /// one behind `path` down to the temporary folder and open the copy; the
    /// answer is `false` when there is nothing to fetch (no server, or no
    /// attachment of that name in this session).
    fn fetch_server_attachment_then_open(&mut self, path: &str) -> bool {
        let Some(base) = self.mention_server_base() else {
            return false;
        };
        let Some(session_id) = self.active_session_id.clone() else {
            return false;
        };
        let Some(attachment) = self
            .active_session()
            .and_then(|session| {
                session
                    .messages
                    .iter()
                    .flat_map(|message| message.attachments.iter())
                    .find(|attachment| attachment.relative_path.as_deref() == Some(path))
            })
            .cloned()
        else {
            return false;
        };
        let cache = std::env::temp_dir().join("blazer-adjuntos");
        let Some(destination) = open_with::temp_copy_path(&cache, path) else {
            return false;
        };
        let remote = mentions::RemoteItem {
            session_id,
            item_id: attachment.id.clone(),
            // A published artifact is fetched by its own route.
            origin: if attachment.kind.as_deref() == Some("model") {
                "model".to_string()
            } else {
                "user".to_string()
            },
            name: attachment.name.clone(),
        };
        let token = self.server_api_token_snapshot();
        let failures = self.open_failures.clone();
        tokio::spawn(async move {
            let result =
                crate::tui::mention_fetch::download(&base, token.as_deref(), &remote, &destination)
                    .await;
            let message = match result {
                Ok(copy) => match open_with::launch(&copy) {
                    Ok(()) => return,
                    Err(message) => message,
                },
                Err(error) => error,
            };
            if let Ok(mut slot) = failures.lock() {
                slot.push(message);
            }
        });
        true
    }

    /// Put the reason in the footer, where the keys and the queue already are.
    pub(super) fn say_open_failed(&mut self, message: String) {
        self.open_notice = Some((message, Instant::now()));
    }

    /// The footer's line while a file it could not open is still news.
    pub(super) fn open_failed_footer(&self) -> Option<(String, Tone)> {
        let (message, when) = self.open_notice.as_ref()?;
        if when.elapsed() >= OPEN_NOTICE {
            return None;
        }
        Some((message.clone(), Tone::Warning))
    }

    /// Take whatever the downloads answered since the last frame. `true` when
    /// the footer changed, so the loop knows to repaint.
    pub(super) fn poll_open_failures(&mut self) -> bool {
        let failures = self
            .open_failures
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default();
        let Some(last) = failures.into_iter().next_back() else {
            return false;
        };
        self.say_open_failed(last);
        true
    }
}

/// One cell range, for the tests that do not paint a whole frame.
#[cfg(test)]
fn open_region(x: u16, y: u16, width: u16, path: &str) -> open_with::OpenRegion {
    open_with::OpenRegion {
        rect: Rect::new(x, y, width, 1),
        path: path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::machine_guard;
    use crate::tui::machine_guard_tests::Sentinels;

    fn app_with_region(path: &str) -> App {
        let mut app = App::default();
        app.open_regions = vec![open_region(2, 3, 9, path)];
        app
    }

    /// The click is about the cells the frame painted, not about the row: three
    /// columns off the marker is nothing to open.
    #[test]
    fn only_the_cells_of_the_marker_answer() {
        let mut app = app_with_region("/tmp/foto.png");
        assert!(!app.open_with_system_at(1, 3), "just left of it");
        assert!(!app.open_with_system_at(2, 4), "the row below");
        assert!(app.open_with_system_at(2, 3), "the first column");
        assert!(app.open_with_system_at(10, 3), "the last one");
    }

    /// A file on this machine opens in place, with the system's program, and
    /// nothing is copied anywhere.
    #[test]
    fn a_local_file_is_handed_to_the_system_and_the_click_is_answered() {
        let sentinels = Sentinels::install();
        blazer_common::machine_guard::forget_attempts();
        let dir = std::env::temp_dir().join(format!("blazer-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp");
        let file = dir.join("foto.png");
        std::fs::write(&file, b"png").expect("write");

        let mut app = app_with_region(&file.to_string_lossy());
        assert!(app.open_with_system_at(2, 3));
        let asked: Vec<_> = blazer_common::machine_guard::attempts()
            .into_iter()
            .filter(|exit| {
                *exit == machine_guard::MachineExit::Open(file.to_string_lossy().into_owned())
            })
            .collect();
        assert_eq!(asked.len(), 1, "the file reached the door: {asked:?}");
        assert!(app.open_failed_footer().is_none(), "nothing failed");
        assert!(sentinels.ran().is_empty(), "{:?}", sentinels.ran());
    }

    /// A path with nothing behind it says so in the footer instead of doing
    /// nothing visible, and it is the footer's own line (no transcript noise).
    #[test]
    fn a_missing_file_says_why_in_the_footer() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        let missing = "/tmp/no-existe-de-verdad-152.png";

        app.open_path_with_system(missing);

        let (message, tone) = app.open_failed_footer().expect("the footer says why");
        assert_eq!(tone, Tone::Warning);
        assert!(message.contains(missing), "{message}");
        assert!(app.active_session().map_or(true, |s| s.messages.is_empty()));
    }

    /// The notice is news for a few seconds, not forever.
    #[test]
    fn the_footer_stops_saying_it() {
        let mut app = App::default();
        app.say_open_failed("no hay programa".into());
        app.open_notice = app
            .open_notice
            .take()
            .map(|(message, _)| (message, Instant::now() - OPEN_NOTICE));
        assert!(app.open_failed_footer().is_none());
    }

    /// The whole way round: the composer draws `[Image 1][Image 2]`, the frame
    /// names the cells of each marker for the backend to link, and a Ctrl+click
    /// on the second marker opens the second file — not the one next to it.
    #[test]
    fn the_marker_the_composer_paints_is_the_file_a_ctrl_click_opens() {
        use ratatui::{backend::TestBackend, Terminal};

        let sentinels = Sentinels::install();
        blazer_common::machine_guard::forget_attempts();
        let dir = std::env::temp_dir().join(format!("blazer-marker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp");
        let first = dir.join("uno.png");
        let second = dir.join("dos.png");
        std::fs::write(&first, b"png").expect("write");
        std::fs::write(&second, b"png").expect("write");

        let mut app = App::default();
        app.startup_complete = true;
        app.attach_image_at_cursor(first.to_string_lossy().into_owned());
        app.attach_image_at_cursor(second.to_string_lossy().into_owned());

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| crate::tui::render::ui(f, &mut app))
            .unwrap();

        // The frame names the cells of both markers, for the terminal…
        let spans = app
            .links
            .lock()
            .map(|links| links.clone())
            .unwrap_or_default();
        assert!(
            spans.iter().all(|span| span.url.starts_with("file://")),
            "every link points at a file a terminal can follow: {spans:?}"
        );

        // …and the second marker is the one a Ctrl+click opens, on exactly the
        // cells the backend was told to link. Its chip is the same file, wider.
        let marker = spans
            .iter()
            .find(|span| span.url.ends_with("dos.png") && span.last - span.first + 1 == 9)
            .expect("the marker's own span");
        let region = app
            .open_regions
            .iter()
            .find(|region| {
                region.rect.x == marker.first
                    && region.rect.y == marker.row
                    && region.path.ends_with("dos.png")
            })
            .expect("the marker answers the click too");
        assert!(app.open_with_system_at(region.rect.x, region.rect.y));
        let asked: Vec<_> = blazer_common::machine_guard::attempts()
            .into_iter()
            .filter(|exit| {
                *exit == machine_guard::MachineExit::Open(second.to_string_lossy().into_owned())
            })
            .collect();
        assert_eq!(asked.len(), 1, "the marker opened its own file: {asked:?}");
        assert!(sentinels.ran().is_empty(), "{:?}", sentinels.ran());
    }
}

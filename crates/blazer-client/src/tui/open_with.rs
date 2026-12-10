//! Handing a file to the machine's own program: the `[Image 1]` of the composer
//! and the chips, opened with the desktop's viewer.
//!
//! Two halves, because a terminal is two different things (lote 152, 07-12):
//!
//! * An **OSC 8 link** around the marker, so a terminal that understands them
//!   (kitty, Windows Terminal, WezTerm…) can open the file on its own — the
//!   same way a link in a browser works, with no help from us.
//! * A **click we answer ourselves**, because a TUI keeps the mouse captured and
//!   the terminal never sees the click: Ctrl+click over the marker or the chip
//!   opens the file here, in a process of its own with the terminal's own
//!   handles closed, so the interface never waits for a viewer.
//!
//! The escape sequences never travel through ratatui's text: a `Line`'s width is
//! measured in characters, and `]8;;file://…` would count as thirty columns of
//! text. They are painted onto the finished cells instead — one cell, one
//! column, and the marker is wrapped exactly where it was drawn.
//!
//! A cell carrying an escape sequence never equals the clean cell of the next
//! frame, so the marker's cells are rewritten every frame: a link that is only
//! repainted in part never loses its opening half.

use std::path::{Path, PathBuf};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::i18n;
use super::machine_guard::{self, MachineExit};

/// A stretch of the frame where `[Image N]` names one of `paths` (1-based):
/// the composer's rows mean the pictures waiting to be sent, a message's rows
/// mean the ones it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MarkerScope {
    pub rows: std::ops::Range<u16>,
    pub paths: Vec<String>,
}

/// What a Ctrl+click would open in this frame's cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenRegion {
    pub rect: Rect,
    pub path: String,
}

/// The systems whose opener this build knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenOs {
    Linux,
    MacOs,
    Windows,
    Other,
}

impl OpenOs {
    /// The system this build runs on. `cfg!` rather than four `#[cfg]` returns:
    /// one expression, and no unreachable half for the compiler to warn about.
    pub(crate) fn current() -> Self {
        if cfg!(target_os = "linux") {
            OpenOs::Linux
        } else if cfg!(target_os = "macos") {
            OpenOs::MacOs
        } else if cfg!(target_os = "windows") {
            OpenOs::Windows
        } else {
            OpenOs::Other
        }
    }
}

/// A marker this row shows: `[Image 2]` starts at `start` and ends at `end`
/// (exclusive, in columns) and names the `index`-th attachment of the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MarkerHit {
    pub start: u16,
    pub end: u16,
    pub index: usize,
}

/// `file:///ruta/absoluta` for a path on this machine, with everything that is
/// not safe in a URL percent-encoded as its UTF-8 bytes. `None` for a path that
/// is not absolute: a link that resolves against the reader's directory is a
/// link to some other file.
pub(crate) fn file_url(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let path = path.to_string_lossy();
    let path = if cfg!(windows) {
        url_path_of_windows(&path)
    } else {
        path.into_owned()
    };
    Some(format!("file://{}", percent_encoded(&path)))
}

/// What follows `file://` for a Windows path: `/D:/Temp/a.png` for a drive,
/// `server/share/a.png` for a network one, without the `\\?\` some APIs add.
#[cfg_attr(not(windows), allow(dead_code))]
fn url_path_of_windows(path: &str) -> String {
    let slashed = path.replace('\\', "/");
    let path = match slashed.strip_prefix("//?/") {
        Some(rest) => match rest.strip_prefix("UNC/") {
            Some(share) => return share.to_string(),
            None => rest,
        },
        None => &slashed,
    };
    match path.strip_prefix("//") {
        Some(share) => share.to_string(),
        None => format!("/{path}"),
    }
}

/// `:` stays: it is legal in a path, and `D%3A` is not a drive to Windows.
fn percent_encoded(path: &str) -> String {
    let mut encoded = String::new();
    for byte in path.as_bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':');
        if keep {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The two halves of an OSC 8 link. Control characters are dropped from the
/// target, so a path can never end the sequence early or start another one.
pub(crate) fn osc8(url: &str) -> (String, String) {
    let clean: String = url.chars().filter(|c| !c.is_control()).take(1024).collect();
    (
        format!("\x1b]8;;{clean}\x1b\\"),
        "\x1b]8;;\x1b\\".to_string(),
    )
}

/// The markers a line of text shows, in order. The number is the attachment's
/// position among the turn's, whatever its kind (`attachment_marker`).
pub(crate) fn markers_in(text: &str) -> Vec<MarkerHit> {
    let mut hits = Vec::new();
    let mut at = 0usize;
    while let Some(open) = text[at..].find('[') {
        let start = at + open;
        let rest = &text[start..];
        let kind_len = ["[Image ", "[Audio ", "[Video "]
            .iter()
            .find(|prefix| rest.starts_with(*prefix))
            .map(|prefix| prefix.len());
        let Some(kind_len) = kind_len else {
            at = start + 1;
            continue;
        };
        let digits_start = start + kind_len;
        let Some(close) = text[digits_start..].find(']') else {
            break;
        };
        let digits = &text[digits_start..digits_start + close];
        let index: usize = match digits.parse() {
            Ok(index) if digits.chars().all(|c| c.is_ascii_digit()) => index,
            _ => {
                at = start + 1;
                continue;
            }
        };
        let end = digits_start + close + 1;
        if index == 0 {
            at = end;
            continue;
        }
        hits.push(MarkerHit {
            // ASCII only: `digits` and the brackets are one column each.
            start: start as u16,
            end: end as u16,
            index,
        });
        at = end;
    }
    hits
}

/// One frame's links: what a Ctrl+click would open, and the spans the backend
/// writes as OSC 8 around those cells.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameLinks {
    pub open: Vec<OpenRegion>,
    pub spans: Vec<super::rehome::LinkSpan>,
}

/// The program and arguments that hand `target` to the system, per system.
/// `None` when this build knows no opener for that system.
pub(crate) fn open_command(os: OpenOs, target: &str) -> Option<(String, Vec<String>)> {
    match os {
        OpenOs::Linux => Some(("xdg-open".to_string(), vec![target.to_string()])),
        OpenOs::MacOs => Some(("open".to_string(), vec![target.to_string()])),
        // `start` is a `cmd.exe` builtin, so spawning it always fails: it is not
        // a program on the PATH, it is a word only the shell understands.
        // `rundll32` invokes the shell's file-protocol handler with no shell
        // in between, so the path is never parsed as a command.
        OpenOs::Windows => Some((
            "rundll32.exe".to_string(),
            vec![
                "url.dll,FileProtocolHandler".to_string(),
                target.to_string(),
            ],
        )),
        OpenOs::Other => None,
    }
}

/// The absolute form of a path the transcript kept: `/attach` accepts a
/// relative one, and both the URL and the viewer resolve against the folder the
/// TUI runs in.
pub(crate) fn absolute(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        std::env::current_dir().ok().map(|dir| dir.join(path))
    }
}

/// Where a server-only attachment is written before it is opened: the system's
/// temporary folder, under the name the person knows. `None` for a path with no
/// file name to keep.
pub(crate) fn temp_copy_path(dir: &Path, path: &str) -> Option<PathBuf> {
    let name = Path::new(path).file_name()?.to_string_lossy().into_owned();
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(dir.join(name))
}

/// Hand `path` to the machine's program for its kind. The viewer is a process of
/// its own with the terminal's handles closed: the interface never waits for it,
/// and a viewer that prints cannot draw over the frame.
///
/// A test build records the request instead of opening anything (the same
/// barrier the browser behind `/login` goes through).
pub(crate) fn launch(path: &Path) -> Result<(), String> {
    let target = path.to_string_lossy().into_owned();
    if machine_guard::barred() {
        machine_guard::stopped(MachineExit::Open(target));
        return Ok(());
    }
    let Some((program, args)) = open_command(OpenOs::current(), &target) else {
        return Err(program_missing(&target));
    };
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_child| ())
        .map_err(|_| program_missing(&target))
}

fn program_missing(target: &str) -> String {
    i18n::t(
        &i18n::resolve_lang(),
        "open-no-program",
        &[("path", &target)],
    )
    .to_string()
}

/// One line per column of `y`, so a marker's offset in the string is its column
/// on screen. A symbol that is not one ASCII character covers its columns with a
/// character no marker contains, so the offsets still line up.
fn row_columns(buf: &Buffer, y: u16) -> String {
    let area = buf.area;
    let mut text = String::new();
    for x in area.x..area.x.saturating_add(area.width) {
        let symbol = buf[(x, y)].symbol();
        let width = UnicodeWidthStr::width(symbol).max(1);
        let mut chars = symbol.chars();
        let single = match (chars.next(), chars.next()) {
            (Some(ch), None) if ch.is_ascii() => Some(ch),
            _ => None,
        };
        for _ in 0..width {
            text.push(single.unwrap_or('\u{0}'));
        }
    }
    text
}

/// The markers of one row that name one of `paths`, as the cells to link.
pub(crate) fn markers_in_row(buf: &Buffer, y: u16, paths: &[String]) -> Vec<(Rect, String)> {
    let mut found = Vec::new();
    for hit in markers_in(&row_columns(buf, y)) {
        let Some(path) = hit
            .index
            .checked_sub(1)
            .and_then(|i| paths.get(i))
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        found.push((
            Rect::new(buf.area.x + hit.start, y, hit.end - hit.start, 1),
            path.clone(),
        ));
    }
    found
}

/// The links of one frame: every marker inside a scope, and every chip whose
/// rectangle a renderer already knows. `ready` are regions a renderer knows the
/// exact cells of but chose not to link — a chat chip, whose rectangle is the
/// whole row because a wrapped line puts its columns out of reach. Nothing is
/// written into a cell: the spans go to the backend, which writes the escape
/// sequences between its runs (`rehome::Rehome`).
pub(crate) fn frame_links(
    buf: &Buffer,
    scopes: &[MarkerScope],
    chips: &[OpenRegion],
    ready: &[OpenRegion],
) -> FrameLinks {
    let mut links = FrameLinks::default();
    let mut push = |rect: Rect, path: String| {
        if rect.width > 0 {
            links.spans.push(super::rehome::LinkSpan {
                row: rect.y,
                first: rect.x,
                last: rect.x.saturating_add(rect.width).saturating_sub(1),
                url: absolute(&path)
                    .as_deref()
                    .and_then(file_url)
                    .unwrap_or_default(),
            });
        }
        links.open.push(OpenRegion { rect, path });
    };
    for scope in scopes {
        for y in scope.rows.clone() {
            if y < buf.area.y || y >= buf.area.y.saturating_add(buf.area.height) {
                continue;
            }
            for (rect, path) in markers_in_row(buf, y, &scope.paths) {
                push(rect, path);
            }
        }
    }
    for chip in chips {
        push(chip.rect, chip.path.clone());
    }
    for region in ready {
        // Not linked: the row is not the chip, and a link over its padding
        // would open the file from cells that show nothing.
        links.open.push(region.clone());
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(width: u16, height: u16) -> Buffer {
        Buffer::empty(Rect::new(0, 0, width, height))
    }

    fn paint_row(buf: &mut Buffer, y: u16, text: &str) {
        for (x, ch) in text.chars().enumerate() {
            let symbol = ch.to_string();
            buf[(x as u16, y)].set_symbol(&symbol);
        }
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn a_path_that_cannot_resolve_becomes_no_link() {
        assert_eq!(file_url(Path::new("foto.png")), None);
        assert_eq!(
            file_url(Path::new("/tmp/foto.png")).as_deref(),
            Some("file:///tmp/foto.png")
        );
    }

    #[test]
    fn the_url_survives_spaces_hashes_and_accents() {
        assert_eq!(
            file_url(Path::new("/home/ana/fotos/una foto.png")).as_deref(),
            Some("file:///home/ana/fotos/una%20foto.png")
        );
        assert_eq!(
            file_url(Path::new("/tmp/ñ#1.png")).as_deref(),
            Some("file:///tmp/%C3%B1%231.png"),
            "a `#` starts a fragment in a URL, and an accent is its UTF-8 bytes"
        );
        assert_eq!(
            file_url(Path::new("/tmp/100%.png")).as_deref(),
            Some("file:///tmp/100%25.png")
        );
    }

    /// `file://D%3A%5CTemp%5Cfoto.png` made Windows say the link was not valid
    /// when the marker was clicked (10-12).
    #[test]
    fn a_windows_path_becomes_a_url_windows_opens() {
        assert_eq!(
            url_path_of_windows(r"D:\Temp\una foto.png"),
            "/D:/Temp/una foto.png"
        );
        assert_eq!(url_path_of_windows(r"\\?\D:\Temp\a.png"), "/D:/Temp/a.png");
        assert_eq!(url_path_of_windows(r"\\nas\fotos\a.png"), "nas/fotos/a.png");
        assert_eq!(url_path_of_windows(r"\\?\UNC\nas\fotos\a.png"), "nas/fotos/a.png");
        assert_eq!(percent_encoded("/D:/Temp/una foto.png"), "/D:/Temp/una%20foto.png");
    }

    #[cfg(windows)]
    #[test]
    fn a_path_on_this_windows_machine_is_a_whole_link() {
        assert_eq!(
            file_url(Path::new(r"D:\Temp\una foto.png")).as_deref(),
            Some("file:///D:/Temp/una%20foto.png")
        );
    }

    #[test]
    fn the_link_is_an_osc_8_with_both_halves() {
        let (open, close) = osc8("file:///tmp/a.png");
        assert_eq!(open, "\x1b]8;;file:///tmp/a.png\x1b\\");
        assert_eq!(close, "\x1b]8;;\x1b\\");
    }

    /// A control character would end the sequence early and let the rest of the
    /// path be read as terminal commands.
    #[test]
    fn a_control_character_never_reaches_the_sequence() {
        let (open, _) = osc8("file:///tmp/a\x07b\x1b]8;;x.png");
        assert!(!open.contains('\x07'), "{open:?}");
        assert_eq!(open.matches("\x1b]8;;").count(), 1, "{open:?}");
    }

    #[test]
    fn the_three_kinds_of_marker_are_found_where_they_are() {
        let hits = markers_in("mira esto [Image 1] y [Audio 2] y [Video 3]");
        assert_eq!(hits.len(), 3, "{hits:?}");
        assert_eq!(
            hits[0],
            MarkerHit {
                start: 10,
                end: 19,
                index: 1
            }
        );
        assert_eq!(
            hits[1],
            MarkerHit {
                start: 22,
                end: 31,
                index: 2
            }
        );
        assert_eq!(
            hits[2],
            MarkerHit {
                start: 34,
                end: 43,
                index: 3
            }
        );
    }

    #[test]
    fn text_that_only_looks_like_a_marker_names_nothing() {
        assert!(markers_in("[Image ]").is_empty());
        assert!(markers_in("[Image x]").is_empty());
        assert!(markers_in("[Image 0]").is_empty());
        assert!(markers_in("[File 1] [Imagen 1] [Image 1").is_empty());
        assert_eq!(
            markers_in("[Image 1][Image 2]")
                .iter()
                .map(|hit| hit.index)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn every_system_has_an_opener_and_windows_is_not_start() {
        assert_eq!(
            open_command(OpenOs::Linux, "/tmp/a.png"),
            Some(("xdg-open".to_string(), vec!["/tmp/a.png".to_string()]))
        );
        assert_eq!(
            open_command(OpenOs::MacOs, "/tmp/a.png"),
            Some(("open".to_string(), vec!["/tmp/a.png".to_string()]))
        );
        // `start` is a cmd.exe builtin, not a program: spawning it always fails.
        assert_eq!(
            open_command(OpenOs::Windows, "C:\\fotos\\a.png"),
            Some((
                "rundll32.exe".to_string(),
                vec![
                    "url.dll,FileProtocolHandler".to_string(),
                    "C:\\fotos\\a.png".to_string()
                ]
            ))
        );
        assert_eq!(open_command(OpenOs::Other, "/tmp/a.png"), None);
    }

    /// The column a Ctrl+click lands on is the attachment the marker names, and
    /// the number in the marker is its position, not its file name.
    #[test]
    fn a_marker_in_a_row_resolves_to_the_attachment_it_names() {
        let mut buf = buffer(40, 1);
        paint_row(&mut buf, 0, "  mira [Image 2] fin");
        let paths = vec!["/tmp/uno.png".to_string(), "/tmp/dos.png".to_string()];
        let found = markers_in_row(&buf, 0, &paths);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Rect::new(7, 0, 9, 1));
        assert_eq!(found[0].1, "/tmp/dos.png");

        // A marker whose attachment is not there names nothing…
        assert!(markers_in_row(&buf, 0, &["/tmp/uno.png".to_string()]).is_empty());
        // …and one whose attachment kept no path of its own keeps its place
        // without becoming a link to nowhere.
        let mut first = buffer(40, 1);
        paint_row(&mut first, 0, "[Image 1] fin");
        let hole = vec!["".to_string(), "/tmp/dos.png".to_string()];
        assert!(markers_in_row(&first, 0, &hole).is_empty());
    }

    /// And the frame pass names those cells and the URL the terminal will
    /// follow, without writing anything into a symbol: a cell that carries an
    /// escape sequence measures thirty columns and the diff drops the rest of
    /// the line (that is why the sequences go through the backend).
    #[test]
    fn the_frame_links_a_marker_and_remembers_where_it_is() {
        let mut buf = buffer(40, 1);
        paint_row(&mut buf, 0, "[Image 1] y [Audio 2]");
        let scopes = vec![MarkerScope {
            rows: 0..1,
            paths: vec!["/tmp/una foto.png".to_string(), "/tmp/nota.mp3".to_string()],
        }];

        let links = frame_links(&buf, &scopes, &[], &[]);

        assert_eq!(links.open.len(), 2, "{links:?}");
        assert_eq!(links.open[0].path, "/tmp/una foto.png");
        assert_eq!(links.open[0].rect, Rect::new(0, 0, 9, 1));
        assert_eq!(links.open[1].path, "/tmp/nota.mp3");
        assert_eq!(links.open[1].rect, Rect::new(12, 0, 9, 1));
        assert_eq!(
            links.spans,
            vec![
                crate::tui::rehome::LinkSpan {
                    row: 0,
                    first: 0,
                    last: 8,
                    url: "file:///tmp/una%20foto.png".to_string(),
                },
                crate::tui::rehome::LinkSpan {
                    row: 0,
                    first: 12,
                    last: 20,
                    url: "file:///tmp/nota.mp3".to_string(),
                },
            ]
        );
        assert!(
            !row_text(&buf, 0).contains('\x1b'),
            "the cells are left exactly as they were painted"
        );
    }

    /// A chip's cells are linked; a chat chip's row is only clickable, because
    /// a link across the padding would open the file from blank cells.
    #[test]
    fn a_chip_is_linked_and_a_ready_region_only_answers_the_click() {
        let buf = buffer(40, 2);
        let chips = vec![OpenRegion {
            rect: Rect::new(2, 0, 6, 1),
            path: "/tmp/a.png".to_string(),
        }];
        let ready = vec![OpenRegion {
            rect: Rect::new(0, 1, 40, 1),
            path: "/tmp/b.png".to_string(),
        }];

        let links = frame_links(&buf, &[], &chips, &ready);

        assert_eq!(links.spans.len(), 1, "{links:?}");
        assert_eq!(links.spans[0].first, 2);
        assert_eq!(links.spans[0].last, 7);
        assert_eq!(links.open.len(), 2);
        assert_eq!(links.open[1].path, "/tmp/b.png");
    }

    #[test]
    fn the_temporary_file_keeps_its_name_so_the_viewer_knows_what_it_is() {
        let dir = std::path::Path::new("/tmp/blazer-adjuntos");
        assert_eq!(
            temp_copy_path(dir, "/data/sessions/s1/assets/user/foto con espacios.png"),
            Some(dir.join("foto con espacios.png"))
        );
        assert_eq!(temp_copy_path(dir, "/"), None, "no name to keep");
        assert_eq!(
            temp_copy_path(dir, "../fuera.png"),
            Some(dir.join("fuera.png"))
        );
    }
}

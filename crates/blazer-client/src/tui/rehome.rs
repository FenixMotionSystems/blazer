//! A backend that never trusts where a character left the cursor — and that
//! writes the frame's links where a cell cannot carry them.
//!
//! ratatui's crossterm backend omits the cursor move when the next cell is one
//! column to the right of the last one written, on the assumption that printing
//! a cell advanced the cursor one column. That only holds for certain with ASCII.
//! After a symbol with U+FE0F its diff also sends the filler cell at x+1, so kitty,
//! having advanced two columns, drew the rest of the run one column to the right.
//! ratatui never knew: clearing the row later missed the last letter of each word,
//! which stayed on screen until Ctrl+L, and a run reaching the right edge wrapped
//! and split the scrollbar ("e", "d ]", 2026-11-03). Terminals also disagree about
//! the width of many others (✍ is 1 for `unicode-width` and 2 for kitty).
//!
//! So a run of cells ends after any symbol that is not ASCII, and the next one
//! starts with an absolute move: whatever a terminal thinks a character measures,
//! the error dies on that same cell.
//!
//! And a link has to be written here too, around the cells it covers, for the
//! same reason read backwards: an OSC 8 sequence *inside* a cell's symbol makes
//! that cell measure thirty columns (`unicode-width` counts its letters), so the
//! diff decides the next twenty-nine cells are the wide symbol's filler and
//! never writes them — the marker came out as `[` and a blank line (lote 152).
//! The spans arrive from `render::ui` in [`shared_links`] and leave as bytes
//! between the cells' runs, where nothing measures them.

use std::io::Write as _;
use std::sync::{Arc, Mutex, OnceLock};

use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};

/// One link of the frame being written: the cells it covers and where it goes.
/// `None` when the file has no URL a terminal could follow, in which case the
/// cells are written as plain text and only the Ctrl+click knows about them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkSpan {
    pub row: u16,
    pub first: u16,
    pub last: u16,
    pub url: String,
}

/// The links of the frame being written: filled by `render::ui` before the diff
/// goes out, read by the backend as it writes.
pub(crate) type LinkMap = Arc<Mutex<Vec<LinkSpan>>>;

/// The one map of this process — a terminal has one frame in flight, and the
/// TUI builds its `App` and its backend in different places.
pub(crate) fn shared_links() -> LinkMap {
    static LINKS: OnceLock<LinkMap> = OnceLock::new();
    LINKS
        .get_or_init(|| Arc::new(Mutex::new(Vec::new())))
        .clone()
}

pub(crate) struct Rehome<B> {
    pub(crate) inner: B,
    links: LinkMap,
}

impl<B> Rehome<B> {
    /// The ordinary one: the links `render::ui` leaves in [`shared_links`].
    pub(crate) fn new(inner: B) -> Self {
        Self {
            inner,
            links: shared_links(),
        }
    }

    /// A map of its own, for a test that writes a frame with known links while
    /// the rest of the suite paints its own.
    #[cfg(test)]
    pub(crate) fn with_links(inner: B, links: LinkMap) -> Self {
        Self { inner, links }
    }
}

impl<W> Backend for Rehome<CrosstermBackend<W>>
where
    W: std::io::Write,
{
    type Error = std::io::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let spans = self
            .links
            .lock()
            .map(|links| links.clone())
            .unwrap_or_default();
        // A span may repaint only some of its cells (a diff that changed one
        // letter): the link still has to be open before the first one written,
        // or that cell is drawn without it. And it has to close on the first
        // cell written *outside* it, or every cell after would be drawn inside
        // the link — the diff of `[Image 1]` → `[Image 2]` writes only the
        // digit, whose neighbours never come back to close it.
        let mut open: Option<usize> = None;
        let mut run: Vec<(u16, u16, &'a Cell)> = Vec::new();
        for item in content {
            let (x, y, cell) = item;
            let span = spans.iter().position(|span| {
                !span.url.is_empty() && span.row == y && x >= span.first && x <= span.last
            });
            if open != span {
                let batch: Vec<(u16, u16, &Cell)> = run.drain(..).collect();
                self.write_run(batch)?;
                if let Some(index) = open {
                    let (_, close) = crate::tui::open_with::osc8(&spans[index].url);
                    self.inner.write_all(close.as_bytes())?;
                }
                if let Some(index) = span {
                    let (sequence, _) = crate::tui::open_with::osc8(&spans[index].url);
                    self.inner.write_all(sequence.as_bytes())?;
                }
                open = span;
            }
            run.push(item);
            if !cell.symbol().is_ascii() {
                let batch: Vec<(u16, u16, &Cell)> = run.drain(..).collect();
                self.write_run(batch)?;
            }
        }
        let batch: Vec<(u16, u16, &Cell)> = run.drain(..).collect();
        self.write_run(batch)?;
        if let Some(index) = open {
            let (_, close) = crate::tui::open_with::osc8(&spans[index].url);
            self.inner.write_all(close.as_bytes())?;
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        Backend::flush(&mut self.inner)
    }
}

impl<W> Rehome<CrosstermBackend<W>>
where
    W: std::io::Write,
{
    fn write_run<'a>(&mut self, run: Vec<(u16, u16, &'a Cell)>) -> Result<(), std::io::Error> {
        if run.is_empty() {
            return Ok(());
        }
        Backend::draw(&mut self.inner, run.into_iter())
    }
}

/// The rest of the TUI writes to the backend directly (title, keyboard modes).
impl<B: std::io::Write> std::io::Write for Rehome<B> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkMap, LinkSpan, Rehome};
    use ratatui::backend::{Backend, CrosstermBackend};
    use ratatui::buffer::Cell;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Sent(Arc<Mutex<Vec<u8>>>);

    impl Write for Sent {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn bytes_for(symbols: &[&str]) -> String {
        bytes_for_with(symbols, Arc::new(Mutex::new(Vec::new())))
    }

    fn bytes_for_with(symbols: &[&str], links: LinkMap) -> String {
        let cells: Vec<Cell> = symbols
            .iter()
            .map(|symbol| {
                let mut cell = Cell::default();
                cell.set_symbol(symbol);
                cell
            })
            .collect();
        let sent = Sent::default();
        let mut backend = Rehome::with_links(CrosstermBackend::new(sent.clone()), links);
        backend
            .draw(
                cells
                    .iter()
                    .enumerate()
                    .map(|(x, cell)| (x as u16, 0u16, cell)),
            )
            .unwrap();
        Backend::flush(&mut backend).unwrap();
        let bytes = sent.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    // The bug: the filler cell after ✏️ went out with no move, one column off in
    // kitty, and everything after it with it. Replaying these bytes through
    // kitty's own screen gave the letters of the capture of 2026-11-03.
    #[test]
    fn a_cell_after_a_symbol_that_is_not_ascii_gets_its_own_cursor_move() {
        let sent = bytes_for(&["\u{270f}\u{fe0f}", " ", "x", "y"]);
        assert!(sent.contains("\x1b[1;2H"), "the filler: {sent:?}");
        assert!(
            sent.contains("\x1b[1;2H "),
            "the move comes right before the filler: {sent:?}"
        );
    }

    // ✍ is one column for the app and two for kitty, with no selector to see.
    #[test]
    fn it_does_not_depend_on_the_selector() {
        let sent = bytes_for(&["\u{270d}", "x"]);
        assert!(sent.contains("\x1b[1;2H"), "{sent:?}");
    }

    // A move per cell would bloat every frame, and on Windows the console is slow.
    #[test]
    fn plain_text_stays_in_one_run() {
        let sent = bytes_for(&["a", "b", "c"]);
        assert_eq!(sent.matches('H').count(), 1, "{sent:?}");
    }

    /// The link goes around the cells of the marker and nowhere else: open
    /// before the `[`, close after the `]`, and the text in between untouched
    /// (lote 152).
    #[test]
    fn a_link_opens_before_its_first_cell_and_closes_after_its_last() {
        let links: LinkMap = Arc::new(Mutex::new(vec![LinkSpan {
            row: 0,
            first: 1,
            last: 3,
            url: "file:///tmp/a.png".to_string(),
        }]));
        let sent = bytes_for_with(&["x", "[", "a", "]", "y"], links);

        let open = "\x1b]8;;file:///tmp/a.png\x1b\\";
        let close = "\x1b]8;;\x1b\\";
        let opened = sent.find(open).expect("the opening half");
        let closed = sent.find(close).expect("the closing half");
        // `[a]` is the run of linked cells; a bare `[` would find the one in
        // the cursor-move sequence that precedes it.
        let first_cell = sent.find("[a]").expect("the marker's cells");
        let last_cell = sent[first_cell..]
            .find(']')
            .map(|at| at + first_cell)
            .expect("the marker's last cell");
        assert!(
            opened < first_cell,
            "the link opens before the `[`: {sent:?}"
        );
        assert!(
            last_cell < closed,
            "and closes after the `]`, once its cells are written: {sent:?}"
        );
        assert!(opened < closed);
        assert_eq!(sent.matches("\x1b]8;;").count(), 2, "{sent:?}");
        // The cells keep their own symbols: the escape is not inside one.
        assert!(sent.contains("[a]"), "{sent:?}");
    }

    /// A diff that only repaints one letter still opens the link first.
    #[test]
    fn a_partial_repaint_of_a_linked_run_still_opens_the_link() {
        let links: LinkMap = Arc::new(Mutex::new(vec![LinkSpan {
            row: 0,
            first: 0,
            last: 4,
            url: "file:///tmp/a.png".to_string(),
        }]));
        let cells: Vec<Cell> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|symbol| {
                let mut cell = Cell::default();
                cell.set_symbol(symbol);
                cell
            })
            .collect();
        let sent = Sent::default();
        let mut backend = Rehome::with_links(CrosstermBackend::new(sent.clone()), links);
        // Only the middle cell changed, as the diff would hand it over.
        backend
            .draw(std::iter::once((2u16, 0u16, &cells[2])))
            .unwrap();
        Backend::flush(&mut backend).unwrap();
        let bytes = String::from_utf8(sent.0.lock().unwrap().clone()).unwrap();
        assert!(
            bytes.contains("\x1b]8;;file:///tmp/a.png\x1b\\"),
            "the cell is written with its link: {bytes:?}"
        );
    }

    /// A frame with no links writes no sequence at all.
    #[test]
    fn a_frame_without_links_is_plain_bytes() {
        let sent = bytes_for(&["a", "b"]);
        assert!(!sent.contains("\x1b]8;;"), "{sent:?}");
    }

    /// `[Image 1]` → `[Image 2]` hands the diff one cell: the digit. The link
    /// opens there, and the next cell written — anywhere else on the screen —
    /// must not be drawn inside it.
    #[test]
    fn a_repaint_that_leaves_the_link_closes_it_before_the_next_cell() {
        let links: LinkMap = Arc::new(Mutex::new(vec![LinkSpan {
            row: 0,
            first: 0,
            last: 4,
            url: "file:///tmp/a.png".to_string(),
        }]));
        let symbols = ["a", "b", "c", "d", "e"];
        let cells: Vec<Cell> = symbols
            .iter()
            .map(|symbol| {
                let mut cell = Cell::default();
                cell.set_symbol(symbol);
                cell
            })
            .collect();
        let sent = Sent::default();
        let mut backend = Rehome::with_links(CrosstermBackend::new(sent.clone()), links);
        // The changed digit, and then an unrelated cell of another row.
        let mut outside = Cell::default();
        outside.set_symbol("z");
        backend
            .draw(vec![(2u16, 0u16, &cells[2]), (7u16, 3u16, &outside)].into_iter())
            .unwrap();
        Backend::flush(&mut backend).unwrap();
        let bytes = String::from_utf8(sent.0.lock().unwrap().clone()).unwrap();

        assert_eq!(
            bytes.matches("\x1b]8;;").count(),
            2,
            "one link, opened and closed: {bytes:?}"
        );
        let closed = bytes.rfind("\x1b]8;;\x1b\\").expect("the closing half");
        let lone = bytes.find('z').expect("the cell outside the link");
        assert!(
            closed < lone,
            "the link is closed before the next cell: {bytes:?}"
        );
    }

    /// A path that has no URL is not linked at all: the terminal gets no
    /// sequence, and only the Ctrl+click knows about those cells.
    #[test]
    fn a_span_without_a_url_writes_nothing() {
        let links: LinkMap = Arc::new(Mutex::new(vec![LinkSpan {
            row: 0,
            first: 0,
            last: 1,
            url: String::new(),
        }]));
        let sent = bytes_for_with(&["a", "b"], links);
        assert!(!sent.contains("\x1b]8;;"), "{sent:?}");
    }
}

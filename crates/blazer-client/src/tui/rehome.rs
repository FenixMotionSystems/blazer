//! A backend that never trusts where a character left the cursor.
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

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};

pub(crate) struct Rehome<B>(pub(crate) B);

impl<B: Backend> Backend for Rehome<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut run: Vec<(u16, u16, &'a Cell)> = Vec::new();
        for item in content {
            let ends_run = !item.2.symbol().is_ascii();
            run.push(item);
            if ends_run {
                self.0.draw(run.drain(..))?;
            }
        }
        self.0.draw(run.drain(..))
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.0.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.0.set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.0.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.0.clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.0.size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.0.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}

/// The rest of the TUI writes to the backend directly (title, keyboard modes).
impl<B: std::io::Write> std::io::Write for Rehome<B> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::Rehome;
    use ratatui::backend::{Backend, CrosstermBackend};
    use ratatui::buffer::Cell;
    use std::{cell::RefCell, io::Write, rc::Rc};

    #[derive(Clone, Default)]
    struct Sent(Rc<RefCell<Vec<u8>>>);

    impl Write for Sent {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn bytes_for(symbols: &[&str]) -> String {
        let cells: Vec<Cell> = symbols
            .iter()
            .map(|symbol| {
                let mut cell = Cell::default();
                cell.set_symbol(symbol);
                cell
            })
            .collect();
        let sent = Sent::default();
        let mut backend = Rehome(CrosstermBackend::new(sent.clone()));
        backend
            .draw(
                cells
                    .iter()
                    .enumerate()
                    .map(|(x, cell)| (x as u16, 0u16, cell)),
            )
            .unwrap();
        Backend::flush(&mut backend).unwrap();
        let bytes = sent.0.borrow().clone();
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
}

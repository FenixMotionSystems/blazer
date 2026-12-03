//! Where a modal's list is scrolled to, and which row is under the pointer.
//!
//! The rule is opencode's, and it is the one people expect from a list:
//!
//! * the **wheel scrolls the list** and leaves the highlight where it is;
//! * the **arrows move the highlight**, and the list follows it only far enough
//!   to keep it in view;
//! * the **pointer moves the highlight only when it actually moves** over a row;
//! * a click lands on the row under the pointer, which is the row drawn there.
//!
//! The pickers used to draw with a fresh `ListState` every frame — offset zero,
//! the selection wherever ratatui chose to put it — while the click handler
//! assumed offset zero as well. On a list longer than its window the row under
//! the pointer and the row the click acted on were different rows.

/// Where the list was drawn this frame, for turning a pointer position into a
/// row. Written by the renderer, read by hover and click.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListGeometry {
    /// Screen row of the first item.
    pub top: u16,
    /// Rows per item (1 for a plain list, 2 for a title and a preview).
    pub item_height: u16,
    /// Index of the first item drawn.
    pub offset: usize,
    /// How many items are in the list in total.
    pub len: usize,
    /// How many items fit in the window.
    pub visible: usize,
}

impl ListGeometry {
    /// The item drawn at screen row `y`, if any.
    pub fn index_at(&self, y: u16) -> Option<usize> {
        if self.item_height == 0 || y < self.top {
            return None;
        }
        let slot = ((y - self.top) / self.item_height) as usize;
        if slot >= self.visible {
            return None;
        }
        let index = self.offset + slot;
        (index < self.len).then_some(index)
    }
}

/// Settle the scroll offset for a frame and return it.
///
/// `seen` remembers the `(selected, len)` the last frame was drawn for. When
/// either changed (an arrow, the pointer, the filter) the selection is brought
/// into view with the least movement; when neither did, the offset stays where
/// the wheel left it. Always clamped to the list.
pub fn settle(
    scroll: &mut usize,
    seen: &mut Option<(usize, usize)>,
    selected: usize,
    len: usize,
    visible: usize,
) -> usize {
    let visible = visible.max(1);
    if *seen != Some((selected, len)) {
        if selected < *scroll {
            *scroll = selected;
        } else if selected >= *scroll + visible {
            *scroll = selected + 1 - visible;
        }
        *seen = Some((selected, len));
    }
    *scroll = (*scroll).min(len.saturating_sub(visible));
    *scroll
}

/// Move the viewport by `delta` items. Clamped when next drawn.
pub fn wheel(scroll: &mut usize, delta: isize) {
    *scroll = if delta < 0 {
        scroll.saturating_sub(delta.unsigned_abs())
    } else {
        scroll.saturating_add(delta as usize)
    };
}

/// The wheel over a list picker. A list longer than its window scrolls the
/// window and leaves the highlight on its row (the rule above). A list that
/// fits whole has no window to move, and a wheel that did nothing there read as
/// a picker deaf to the mouse (the `/effort` selector, 03-12): one notch moves
/// the highlight one row instead.
///
/// `geometry` is the list as it was last drawn; before the first frame the
/// list is taken to fit.
pub fn wheel_list(
    scroll: &mut usize,
    selected: &mut usize,
    geometry: Option<ListGeometry>,
    len: usize,
    delta: isize,
) {
    let overflows = geometry.is_some_and(|g| g.len > g.visible);
    if overflows {
        wheel(scroll, delta);
        return;
    }
    if len == 0 {
        return;
    }
    *selected = if delta < 0 {
        selected.saturating_sub(1)
    } else {
        (*selected + 1).min(len - 1)
    };
}

/// Draw a picker's rows from its persistent `scroll` and return where they
/// landed, so hover, click and wheel answer for the row drawn under the
/// pointer. Every list picker draws through here: one place decides how a
/// list scrolls, and a new picker gets the mouse by drawing with it.
///
/// `items` are the whole filtered list, already styled (the highlight is
/// painted by the caller, the same as before); `item_height` is the rows each
/// item takes.
pub fn draw(
    f: &mut ratatui::Frame,
    area: ratatui::layout::Rect,
    items: Vec<ratatui::widgets::ListItem<'_>>,
    item_height: u16,
    selected: usize,
    scroll: &mut usize,
    seen: &mut Option<(usize, usize)>,
) -> ListGeometry {
    use ratatui::widgets::{List, ListState};
    let item_height = item_height.max(1);
    let visible = ((area.height / item_height) as usize).max(1);
    let len = items.len();
    let offset = settle(scroll, seen, selected, len, visible);
    let shown: Vec<_> = items.into_iter().skip(offset).take(visible).collect();
    let mut state =
        ListState::default().with_selected(selected.checked_sub(offset).filter(|row| *row < visible));
    f.render_stateful_widget(List::new(shown), area, &mut state);
    ListGeometry {
        top: area.y,
        item_height,
        offset,
        len,
        visible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_is_brought_into_view_with_the_least_movement() {
        let (mut scroll, mut seen) = (0, None);
        assert_eq!(settle(&mut scroll, &mut seen, 0, 50, 10), 0);
        assert_eq!(
            settle(&mut scroll, &mut seen, 12, 50, 10),
            3,
            "just enough to show row 12 at the bottom"
        );
        assert_eq!(
            settle(&mut scroll, &mut seen, 11, 50, 10),
            3,
            "still in view: no movement"
        );
        assert_eq!(
            settle(&mut scroll, &mut seen, 2, 50, 10),
            2,
            "above the window: it becomes the top row"
        );
    }

    #[test]
    fn the_wheel_scrolls_and_the_highlight_stays_put() {
        let (mut scroll, mut seen) = (0, None);
        settle(&mut scroll, &mut seen, 4, 50, 10);
        wheel(&mut scroll, 15);
        assert_eq!(
            settle(&mut scroll, &mut seen, 4, 50, 10),
            15,
            "the list moved…"
        );
        assert_eq!(
            seen,
            Some((4, 50)),
            "…and the selection is still row 4, now out of view"
        );
        wheel(&mut scroll, -100);
        assert_eq!(
            settle(&mut scroll, &mut seen, 4, 50, 10),
            0,
            "clamped at the top"
        );
        wheel(&mut scroll, 1000);
        assert_eq!(
            settle(&mut scroll, &mut seen, 4, 50, 10),
            40,
            "clamped at the bottom"
        );
    }

    #[test]
    fn typing_in_the_filter_brings_the_selection_back() {
        let (mut scroll, mut seen) = (0, None);
        settle(&mut scroll, &mut seen, 0, 50, 10);
        wheel(&mut scroll, 30);
        settle(&mut scroll, &mut seen, 0, 50, 10);
        // The list shrinks to 5 matches: the first one must be on screen.
        assert_eq!(settle(&mut scroll, &mut seen, 0, 5, 10), 0);
    }

    #[test]
    fn a_pointer_row_maps_to_the_item_drawn_there() {
        let geometry = ListGeometry {
            top: 6,
            item_height: 2,
            offset: 7,
            len: 20,
            visible: 5,
        };
        assert_eq!(geometry.index_at(6), Some(7));
        assert_eq!(
            geometry.index_at(7),
            Some(7),
            "the second line of an item is the same item"
        );
        assert_eq!(geometry.index_at(8), Some(8));
        assert_eq!(geometry.index_at(5), None, "above the list");
        assert_eq!(geometry.index_at(16), None, "below the last visible item");
        let short = ListGeometry {
            top: 0,
            item_height: 1,
            offset: 0,
            len: 3,
            visible: 10,
        };
        assert_eq!(short.index_at(5), None, "past the end of a short list");
    }

    #[test]
    fn the_wheel_over_a_list_that_fits_moves_the_highlight() {
        let fits = Some(ListGeometry {
            top: 0,
            item_height: 1,
            offset: 0,
            len: 5,
            visible: 10,
        });
        let (mut scroll, mut selected) = (0, 2);
        wheel_list(&mut scroll, &mut selected, fits, 5, 3);
        assert_eq!((scroll, selected), (0, 3), "one notch, one row");
        wheel_list(&mut scroll, &mut selected, fits, 5, 3);
        wheel_list(&mut scroll, &mut selected, fits, 5, 3);
        assert_eq!(selected, 4, "stops at the last row");
        wheel_list(&mut scroll, &mut selected, fits, 5, -3);
        assert_eq!(selected, 3);

        let overflows = Some(ListGeometry {
            len: 50,
            ..fits.unwrap()
        });
        wheel_list(&mut scroll, &mut selected, overflows, 50, 3);
        assert_eq!((scroll, selected), (3, 3), "a long list scrolls its window");
    }
}

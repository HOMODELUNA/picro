//! The `/model` and `/resume` pickers: an interactive menu instead of a number.
//!
//! pi opens a selector for both: a filterable list drawn above the editor where
//! the arrow keys move, typing narrows it, Enter picks, and Esc cancels. The
//! number lists picro used before needed the user to read a list of indices and
//! retype one; a selector is the same list with the movement built in.
//!
//! Like [`super::completion`], the state here is pure — it holds the entries,
//! the filter text, and the selected row, and the renderer reads it. The event
//! loop decides which keys reach it (`super::Idle::Selector`), so a key that
//! would edit the editor is never seen here.

/// One row of a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What the row is called: a model's `provider/id` or a session's label.
    pub label: String,
    /// The row's right-hand part: a model's name or a session's id and age.
    pub description: String,
    /// The value the picker reports when the row is chosen.
    pub value: String,
    /// Marks the row that is currently active, e.g. the current model.
    pub current: bool,
}

/// Which picker is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Model,
    Session,
}

/// An open picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    kind: Kind,
    entries: Vec<Entry>,
    /// The filter text typed since the picker opened.
    filter: String,
    /// Indices into `entries` that match `filter`, in display order.
    visible: Vec<usize>,
    /// Index into `visible` of the selected row.
    selected: usize,
}

/// How many rows a picker shows at once, matching the completion list.
pub const MAX_ROWS: usize = 8;

impl Selector {
    pub fn new(kind: Kind, entries: Vec<Entry>) -> Self {
        let mut selector = Self {
            kind,
            entries,
            filter: String::new(),
            visible: Vec::new(),
            selected: 0,
        };
        selector.refilter();
        selector
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The rows currently shown, in display order.
    pub fn visible(&self) -> Vec<&Entry> {
        self.visible
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .collect()
    }

    /// How many rows the picker shows; zero would mean nothing to draw.
    pub fn len(&self) -> usize {
        self.visible.len()
    }

    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// Index of the selected row within [`Self::visible`].
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// The row that would be chosen by Enter, if any.
    pub fn selected_entry(&self) -> Option<&Entry> {
        self.visible
            .get(self.selected)
            .and_then(|index| self.entries.get(*index))
    }

    /// Append typed text to the filter and re-rank the rows.
    pub fn push_filter(&mut self, text: &str) {
        self.filter.push_str(text);
        self.refilter();
    }

    /// Remove the filter's last character.
    pub fn pop_filter(&mut self) {
        if self.filter.pop().is_some() {
            self.refilter();
        }
    }

    /// Clear the filter text, keeping the picker open.
    pub fn clear_filter(&mut self) {
        if self.filter.is_empty() {
            return;
        }
        self.filter.clear();
        self.refilter();
    }

    pub fn next(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.visible.len();
    }

    pub fn previous(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        self.selected = (self.selected + self.visible.len() - 1) % self.visible.len();
    }

    /// Move the selection to a row by original entry index, for a click.
    pub fn select_entry(&mut self, entry_index: usize) {
        if let Some(position) = self.visible.iter().position(|index| *index == entry_index) {
            self.selected = position;
        }
    }

    /// Recompute the visible rows from the filter.
    ///
    /// An empty filter shows every row. Otherwise the same ranking the slash
    /// completion uses applies: prefix hits first, then fuzzy (subsequence)
    /// hits, and a row that does not match at all is hidden. The selected row
    /// follows the entry it was on when that entry is still visible, so typing
    /// does not silently move the choice.
    fn refilter(&mut self) {
        let previous = self.selected_entry().map(|entry| entry.value.clone());
        let query = self.filter.trim().to_string();
        if query.is_empty() {
            self.visible = (0..self.entries.len()).collect();
        } else {
            let mut prefix: Vec<usize> = Vec::new();
            let mut fuzzy: Vec<(i32, usize)> = Vec::new();
            for (index, entry) in self.entries.iter().enumerate() {
                let haystack = format!("{} {}", entry.label, entry.description);
                let lower = haystack.to_lowercase();
                if lower.starts_with(&query.to_lowercase()) {
                    prefix.push(index);
                } else if let Some(score) = super::fuzzy::score(&query, &haystack) {
                    fuzzy.push((score, index));
                }
            }
            fuzzy.sort_by_key(|(score, index)| (*score, *index));
            self.visible = prefix
                .into_iter()
                .chain(fuzzy.into_iter().map(|(_, index)| index))
                .collect();
        }
        self.selected = previous
            .and_then(|value| {
                self.visible
                    .iter()
                    .position(|index| self.entries[*index].value == value)
            })
            .unwrap_or(0);
    }

    /// The rows to draw, with the selected row moved into view.
    ///
    /// Returns `(start, rows)` where `start` is the index into [`Self::visible`]
    /// of the first drawn row, so a click can be mapped back to a row.
    pub fn window(&self) -> (usize, usize, Vec<&Entry>) {
        let rows = self.visible();
        if rows.len() <= MAX_ROWS {
            return (0, self.selected.min(rows.len().saturating_sub(1)), rows);
        }
        let start = self.selected.saturating_sub(MAX_ROWS - 1);
        let window = rows
            .into_iter()
            .skip(start)
            .take(MAX_ROWS)
            .collect::<Vec<_>>();
        (start, self.selected, window)
    }

    /// The title drawn above the rows.
    pub fn title(&self) -> String {
        let name = match self.kind {
            Kind::Model => "Select a model",
            Kind::Session => "Resume a session",
        };
        if self.filter.is_empty() {
            name.to_string()
        } else {
            format!("{name}: {}", self.filter)
        }
    }
}

/// The hint line under the picker, naming the keys that work.
pub fn hint() -> &'static str {
    "↑↓ move · type to filter · Enter select · Esc cancel"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Entry> {
        vec![
            Entry {
                label: "alpha/one".to_string(),
                description: "First".to_string(),
                value: "alpha/one".to_string(),
                current: true,
            },
            Entry {
                label: "alpha/two".to_string(),
                description: "Second".to_string(),
                value: "alpha/two".to_string(),
                current: false,
            },
            Entry {
                label: "beta/three".to_string(),
                description: "Third".to_string(),
                value: "beta/three".to_string(),
                current: false,
            },
        ]
    }

    #[test]
    fn an_empty_filter_shows_every_row_and_the_first_selected() {
        let selector = Selector::new(Kind::Model, entries());
        assert_eq!(selector.len(), 3);
        assert_eq!(selector.selected(), 0);
        assert_eq!(selector.selected_entry().unwrap().value, "alpha/one");
    }

    #[test]
    fn the_arrows_move_and_wrap() {
        let mut selector = Selector::new(Kind::Model, entries());
        selector.next();
        assert_eq!(selector.selected_entry().unwrap().value, "alpha/two");
        selector.next();
        selector.next();
        assert_eq!(selector.selected_entry().unwrap().value, "alpha/one");
        selector.previous();
        assert_eq!(selector.selected_entry().unwrap().value, "beta/three");
    }

    #[test]
    fn typing_narrows_the_rows_and_keeps_the_selection_on_the_same_entry() {
        let mut selector = Selector::new(Kind::Model, entries());
        selector.next(); // on alpha/two
        selector.push_filter("alpha");
        assert_eq!(selector.len(), 2);
        assert_eq!(
            selector.selected_entry().unwrap().value,
            "alpha/two",
            "the row that was selected stays selected while it is still visible"
        );

        selector.push_filter("/tw");
        assert_eq!(selector.len(), 1);
        assert_eq!(selector.selected_entry().unwrap().value, "alpha/two");
    }

    #[test]
    fn a_prefix_hit_ranks_before_a_fuzzy_hit() {
        // `three` is a fuzzy hit for `tee` in `beta/three`, `one`… only one row
        // starts with the query at all, which is `beta/three` for `beta`.
        let mut selector = Selector::new(Kind::Model, entries());
        selector.push_filter("bet");
        assert_eq!(selector.len(), 1);
        assert_eq!(selector.selected_entry().unwrap().label, "beta/three");
    }

    #[test]
    fn a_filter_that_matches_nothing_leaves_no_row_to_pick() {
        let mut selector = Selector::new(Kind::Model, entries());
        selector.push_filter("zzz");
        assert!(selector.is_empty());
        assert!(selector.selected_entry().is_none());
    }

    #[test]
    fn removing_the_filter_brings_the_rows_back() {
        let mut selector = Selector::new(Kind::Model, entries());
        selector.push_filter("beta");
        assert_eq!(selector.len(), 1);
        selector.pop_filter();
        selector.pop_filter();
        assert_eq!(selector.filter(), "be");
        selector.pop_filter();
        selector.pop_filter();
        assert_eq!(selector.len(), 3);
    }

    #[test]
    fn the_window_moves_to_keep_the_selected_row_visible() {
        let many = (0..20)
            .map(|index| Entry {
                label: format!("m/{index}"),
                description: String::new(),
                value: format!("m/{index}"),
                current: false,
            })
            .collect();
        let mut selector = Selector::new(Kind::Model, many);
        for _ in 0..12 {
            selector.next();
        }
        let (start, selected, rows) = selector.window();
        assert_eq!(rows.len(), MAX_ROWS);
        assert!(selected >= start && selected < start + rows.len());
        assert_eq!(rows[selected - start].value, "m/12");
    }

    #[test]
    fn the_title_names_the_picker_and_the_filter() {
        let mut selector = Selector::new(Kind::Session, entries());
        assert_eq!(selector.title(), "Resume a session");
        selector.push_filter("al");
        assert_eq!(selector.title(), "Resume a session: al");
    }

    #[test]
    fn a_click_selects_the_row_it_names() {
        let mut selector = Selector::new(Kind::Model, entries());
        selector.select_entry(2);
        assert_eq!(selector.selected_entry().unwrap().value, "beta/three");
        // A row the filter hides cannot be selected by a click that reached a
        // stale row list.
        selector.push_filter("alpha");
        selector.select_entry(2);
        assert_eq!(selector.selected_entry().unwrap().value, "alpha/one");
    }
}

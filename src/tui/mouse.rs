//! Mouse hit targets for the fullscreen transcript (TUI-09).
//!
//! The renderer records the document rows covered by every clickable block in
//! [`super::UiState::hit_regions`]. [`super::UiState::apply_mouse`] turns a
//! left click into a document row and toggles the matching state, so the
//! hit-test never depends on a real terminal and never touches the editor.
//!
//! The regions are stored against the fullscreen document, not the screen, so
//! scrolling only changes which document row a screen row maps to. Wheel events
//! are handled separately and keep the terminal's native selection intact.

use std::ops::Range;

/// One clickable block in the fullscreen document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    /// A tool card, identified by [`super::tool_render::ToolExecution::id`].
    Tool(usize),
    /// A thinking block, identified by its transcript block id.
    Thinking(usize),
    /// The startup header and its loaded-resources block.
    Resources,
}

/// Document rows covered by one clickable block, end exclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRegion {
    pub target: HitTarget,
    pub lines: Range<usize>,
}

impl HitRegion {
    pub fn new(target: HitTarget, lines: Range<usize>) -> Self {
        Self { target, lines }
    }

    pub fn contains(&self, line: usize) -> bool {
        self.lines.contains(&line)
    }
}

/// Find the target covering `line`, if any.
///
/// Regions never overlap, so the first match is the only match.
pub fn hit_test(regions: &[HitRegion], line: usize) -> Option<HitTarget> {
    regions
        .iter()
        .find(|region| region.contains(line))
        .map(|region| region.target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_found_by_document_row() {
        let regions = vec![
            HitRegion::new(HitTarget::Resources, 0..4),
            HitRegion::new(HitTarget::Tool(3), 10..16),
            HitRegion::new(HitTarget::Thinking(7), 20..23),
        ];
        assert_eq!(hit_test(&regions, 0), Some(HitTarget::Resources));
        assert_eq!(hit_test(&regions, 3), Some(HitTarget::Resources));
        assert_eq!(hit_test(&regions, 4), None);
        assert_eq!(hit_test(&regions, 15), Some(HitTarget::Tool(3)));
        assert_eq!(hit_test(&regions, 16), None);
        assert_eq!(hit_test(&regions, 22), Some(HitTarget::Thinking(7)));
        assert_eq!(hit_test(&regions, 23), None);
        assert_eq!(hit_test(&[], 0), None);
    }
}

//! Startup summary and shortcut hint (spec section 11.7).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::markdown::{self, StyledLine, StyledSpan};
use super::theme::DARK;
use crate::config::settings::QuietStartup;

/// Shortcut hint shown by the full summary and by `quietStartup: "header"`.
pub const SHORTCUT_HINT: &str = "keys: Enter send · Ctrl+J newline · Ctrl+O expand tool output · Ctrl+T thinking · Ctrl+L models · Shift+Tab thinking level · Tab complete · Esc abort · Ctrl+C exit · Ctrl+D exit";

/// Shortcut hint used by the Fullscreen header (spec 11.11.2).
///
/// It is deliberately shorter than [`SHORTCUT_HINT`] so it stays readable in a
/// 40-column terminal without a separate help screen.
pub const HEADER_HINT: &str =
    "Enter send · Ctrl+J newline · Ctrl+O tools · Ctrl+T thinking · Esc abort";

/// Dynamic resource counts shown by the startup summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceCounts {
    /// Loaded skills (spec section 9.7).
    pub skills: usize,
    /// Loaded prompt templates (spec section 9.8).
    pub prompts: usize,
}

impl ResourceCounts {
    pub fn new(skills: usize, prompts: usize) -> Self {
        Self { skills, prompts }
    }
}

/// Values rendered into the startup summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupInfo {
    pub version: String,
    pub model: String,
    pub thinking: String,
    pub cwd: String,
    pub session_id: String,
    /// Session file path, or `"in-memory"`.
    pub session: String,
    /// Basenames of loaded project context files (for example `AGENTS.md`).
    pub context_files: Vec<String>,
    /// Number of loaded skills (spec section 9.7).
    pub skills: usize,
    /// Number of loaded prompt templates (spec section 9.8).
    pub prompts: usize,
}

impl StartupInfo {
    pub fn new(
        model: &str,
        thinking: &str,
        cwd: &Path,
        session_id: &str,
        session_file: Option<&Path>,
        context_files: &[std::path::PathBuf],
        resources: ResourceCounts,
    ) -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            model: model.to_string(),
            thinking: thinking.to_string(),
            cwd: cwd.display().to_string(),
            session_id: session_id.to_string(),
            session: session_file
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "in-memory".to_string()),
            context_files: context_files
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .collect(),
            skills: resources.skills,
            prompts: resources.prompts,
        }
    }

    /// The first startup line.
    pub fn header(&self) -> String {
        format!(
            "picro v{}  {}  thinking={}",
            self.version, self.model, self.thinking
        )
    }

    /// The full summary shown when `quietStartup` is false.
    pub fn lines(&self) -> Vec<String> {
        vec![
            self.header(),
            format!("cwd: {}", self.cwd),
            format!("session: {}  {}", self.session_id, self.session),
            format!("resources: {}", self.resource_summary()),
        ]
    }

    /// `AGENTS.md, 2 skills, 3 prompts` (spec section 11.7).
    pub fn resource_summary(&self) -> String {
        resource_summary(&self.context_files, self.skills, self.prompts)
    }
}

/// Fullscreen startup header plus the loaded-resources block state.
///
/// The block data comes from [`StartupInfo`], so Fullscreen does not maintain a
/// second copy of the context-file, skill, or prompt counts. Collapse state is
/// part of this state, not of the render call, so a resize keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderState {
    pub info: Option<StartupInfo>,
    pub show_hint: bool,
    pub show_resources: bool,
    pub resources_expanded: bool,
    /// Identity of this header instance, used by the Fullscreen document
    /// cache. Every construction gets a fresh value, so replacing the header
    /// can never reuse a stale cached document.
    revision: u64,
}

/// Monotonic source for [`HeaderState::revision`].
static NEXT_HEADER_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_header_revision() -> u64 {
    NEXT_HEADER_REVISION.fetch_add(1, Ordering::Relaxed)
}

impl HeaderState {
    /// Build the header for the configured `quietStartup` level.
    pub fn from_startup(info: &StartupInfo, quiet: QuietStartup) -> Self {
        Self {
            info: Some(info.clone()),
            show_hint: !matches!(quiet, QuietStartup::True),
            show_resources: matches!(quiet, QuietStartup::False),
            resources_expanded: false,
            revision: next_header_revision(),
        }
    }

    /// Cache identity of this header; see [`Self::revision`].
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Toggle the loaded-resources block. Mouse and key bindings land in
    /// TUI-09; this ticket only owns the state and the rendering.
    pub fn toggle_resources(&mut self) -> bool {
        self.resources_expanded = !self.resources_expanded;
        self.revision = next_header_revision();
        self.resources_expanded
    }

    /// Render the header and resource block at `width` columns.
    pub fn render(&self, width: usize) -> Vec<StyledLine> {
        let Some(info) = &self.info else {
            return Vec::new();
        };
        let width = width.max(1);
        let title = DARK.title();
        let dim = DARK.muted();

        let mut lines = Vec::new();
        let header = vec![
            StyledSpan::styled("picro", title),
            StyledSpan::styled(format!(" v{}", info.version), title),
            StyledSpan::styled(format!("  {}  thinking={}", info.model, info.thinking), dim),
        ];
        lines.extend(markdown::wrap(&header, width));

        if self.show_hint {
            lines.extend(markdown::plain_lines(HEADER_HINT, width, dim));
        }

        if self.show_resources {
            if self.resources_expanded {
                lines.extend(markdown::plain_lines("▾ resources", width, dim));
                let context = if info.context_files.is_empty() {
                    "(none)".to_string()
                } else {
                    info.context_files.join(", ")
                };
                lines.extend(markdown::plain_lines(
                    &format!("  context files: {context}"),
                    width,
                    dim,
                ));
                lines.extend(markdown::plain_lines(
                    &format!("  skills: {}", info.skills),
                    width,
                    dim,
                ));
                lines.extend(markdown::plain_lines(
                    &format!("  prompts: {}", info.prompts),
                    width,
                    dim,
                ));
            } else {
                lines.extend(markdown::plain_lines(
                    &format!("▸ resources: {}", info.resource_summary()),
                    width,
                    dim,
                ));
            }
        }

        // Separate the header from the first chat block.
        if !lines.is_empty() {
            lines.push(StyledLine::blank());
        }
        lines
    }
}

/// Render the startup summary for the configured quietness.
pub fn lines(info: &StartupInfo, quiet: QuietStartup) -> Vec<String> {
    match quiet {
        QuietStartup::False => {
            let mut lines = info.lines();
            lines.push(SHORTCUT_HINT.to_string());
            lines
        }
        QuietStartup::True => vec![info.header()],
        QuietStartup::Header => vec![info.header(), SHORTCUT_HINT.to_string()],
    }
}

/// `AGENTS.md, 2 skills, 3 prompts` (spec section 11.7).
fn resource_summary(context_files: &[String], skills: usize, prompts: usize) -> String {
    let mut parts = context_files.to_vec();
    parts.push(format!("{skills} skills"));
    parts.push(format!("{prompts} prompts"));
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn info() -> StartupInfo {
        StartupInfo::new(
            "openai/gpt-5.1",
            "medium",
            Path::new("/work"),
            "0190-session",
            None,
            &[PathBuf::from("/work/AGENTS.md")],
            ResourceCounts::new(2, 3),
        )
    }

    #[test]
    fn full_summary_has_every_section_and_the_hint() {
        let lines = lines(&info(), QuietStartup::False);
        assert_eq!(
            lines,
            vec![
                "picro v0.2.1  openai/gpt-5.1  thinking=medium",
                "cwd: /work",
                "session: 0190-session  in-memory",
                "resources: AGENTS.md, 2 skills, 3 prompts",
                SHORTCUT_HINT,
            ]
        );
    }

    #[test]
    fn the_shortcut_hint_mentions_the_ticket_features() {
        for key in ["Ctrl+O", "Ctrl+T", "Ctrl+L", "Shift+Tab", "Tab complete"] {
            assert!(SHORTCUT_HINT.contains(key), "missing {key}");
        }
    }

    #[test]
    fn quiet_startup_keeps_only_the_first_line() {
        assert_eq!(
            lines(&info(), QuietStartup::True),
            vec!["picro v0.2.1  openai/gpt-5.1  thinking=medium"]
        );
    }

    #[test]
    fn header_mode_keeps_the_first_line_and_the_hint() {
        assert_eq!(
            lines(&info(), QuietStartup::Header),
            vec![
                "picro v0.2.1  openai/gpt-5.1  thinking=medium",
                SHORTCUT_HINT,
            ]
        );
    }

    #[test]
    fn the_header_renders_the_product_version_and_short_hint() {
        let header = HeaderState::from_startup(&info(), QuietStartup::False);
        let lines = header.render(80);
        let texts: Vec<String> = lines.iter().map(StyledLine::text).collect();
        assert_eq!(texts[0], "picro v0.2.1  openai/gpt-5.1  thinking=medium");
        assert_eq!(texts[1], HEADER_HINT);
        assert_eq!(texts[2], "▸ resources: AGENTS.md, 2 skills, 3 prompts");
        assert_eq!(texts.last().unwrap(), "");
        assert!(lines.iter().all(|line| line.width() <= 80));

        let expanded = {
            let mut header = HeaderState::from_startup(&info(), QuietStartup::False);
            assert!(header.toggle_resources());
            header
        };
        let texts: Vec<String> = expanded.render(40).iter().map(StyledLine::text).collect();
        assert!(texts.iter().any(|line| line == "▾ resources"));
        assert!(
            texts
                .iter()
                .any(|line| line == "  context files: AGENTS.md")
        );
        assert!(texts.iter().any(|line| line == "  skills: 2"));
        assert!(texts.iter().any(|line| line == "  prompts: 3"));
        assert!(expanded.resources_expanded);
    }

    #[test]
    fn quiet_startup_controls_the_fullscreen_header_sections() {
        let quiet = HeaderState::from_startup(&info(), QuietStartup::True);
        let texts: Vec<String> = quiet.render(80).iter().map(StyledLine::text).collect();
        assert_eq!(
            texts,
            vec!["picro v0.2.1  openai/gpt-5.1  thinking=medium", ""]
        );

        let header = HeaderState::from_startup(&info(), QuietStartup::Header);
        let texts: Vec<String> = header.render(80).iter().map(StyledLine::text).collect();
        assert_eq!(texts[0], "picro v0.2.1  openai/gpt-5.1  thinking=medium");
        assert_eq!(texts[1], HEADER_HINT);
        assert!(!texts.iter().any(|line| line.contains("resources")));

        assert!(HeaderState::default().render(80).is_empty());
    }

    #[test]
    fn session_file_is_shown_when_persisted() {
        let info = StartupInfo::new(
            "openai/gpt-5.1",
            "off",
            Path::new("/work"),
            "s1",
            Some(Path::new("/work/sessions/s1.jsonl")),
            &[],
            ResourceCounts::default(),
        );
        assert!(info.lines()[2].contains("/work/sessions/s1.jsonl"));
        assert_eq!(info.lines()[3], "resources: 0 skills, 0 prompts");
    }
}

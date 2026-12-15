//! Startup summary and shortcut hint (spec section 11.7).

use std::path::Path;

use crate::config::settings::QuietStartup;

/// Shortcut hint shown by the full summary and by `quietStartup: "header"`.
pub const SHORTCUT_HINT: &str = "keys: Enter send · Ctrl+J newline · Ctrl+O expand tool output · Ctrl+T thinking · Ctrl+L models · Shift+Tab thinking level · Tab complete · Esc abort · Ctrl+C exit · Ctrl+D exit";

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
            format!(
                "resources: {}",
                resource_summary(&self.context_files, self.skills, self.prompts)
            ),
        ]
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
                "picro v0.1.0  openai/gpt-5.1  thinking=medium",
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
            vec!["picro v0.1.0  openai/gpt-5.1  thinking=medium"]
        );
    }

    #[test]
    fn header_mode_keeps_the_first_line_and_the_hint() {
        assert_eq!(
            lines(&info(), QuietStartup::Header),
            vec![
                "picro v0.1.0  openai/gpt-5.1  thinking=medium",
                SHORTCUT_HINT,
            ]
        );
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

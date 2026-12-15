//! Pure command and path completion for the inline editor (spec section 11.3).
//!
//! [`CompletionState`] is filled from the current editor token and the session
//! working directory, so it has no terminal dependency. The renderer shows at
//! most [`MAX_CANDIDATES`] rows above the editor and `Tab` accepts the selected
//! candidate.

use std::path::Path;

use crate::prompt::DynamicCommand;

use super::commands::{self, CompletionCandidate};
use super::editor::Editor;

/// Maximum number of candidates shown above the editor (spec section 11.8).
pub const MAX_CANDIDATES: usize = 5;

/// Current completion candidates and the selected row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionState {
    candidates: Vec<CompletionCandidate>,
    /// Dynamically discovered commands (skills now, prompt templates later).
    extras: Vec<DynamicCommand>,
    selected: usize,
    token: Option<super::editor::Token>,
}

impl CompletionState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn candidates(&self) -> &[CompletionCandidate] {
        &self.candidates
    }

    pub fn len(&self) -> usize {
        self.candidates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn is_active(&self) -> bool {
        !self.candidates.is_empty()
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn clear(&mut self) {
        self.candidates.clear();
        self.selected = 0;
        self.token = None;
    }

    /// Replace the dynamic command candidates used by `/` completion.
    pub fn set_extras(&mut self, extras: Vec<DynamicCommand>) {
        self.extras = extras;
    }

    /// Recompute candidates from the editor's current token.
    ///
    /// The selected row follows the same candidate across refreshes when it is
    /// still present; otherwise the first candidate is selected.
    pub fn refresh(&mut self, editor: &Editor, cwd: &Path) {
        let token = editor.token_before_cursor();
        let candidates = candidates_for_with(&token.text, token.start, cwd, &self.extras);
        let previous = self
            .candidates
            .get(self.selected)
            .map(|candidate| candidate.text.clone());

        self.selected = previous
            .and_then(|text| {
                candidates
                    .iter()
                    .position(|candidate| candidate.text == text)
            })
            .unwrap_or(0);
        self.token = (!candidates.is_empty()).then_some(token);
        self.candidates = candidates;
    }

    /// Move the selection up one row, wrapping at the top.
    pub fn previous(&mut self) {
        if self.candidates.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.candidates.len() - 1
        } else {
            self.selected - 1
        };
    }

    /// Move the selection down one row, wrapping at the bottom.
    pub fn next(&mut self) {
        if self.candidates.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.candidates.len();
    }

    /// Replace the editor token with the selected candidate. Returns whether
    /// anything was accepted.
    pub fn accept(&mut self, editor: &mut Editor) -> bool {
        let Some(candidate) = self.candidates.get(self.selected).cloned() else {
            return false;
        };
        let Some(token) = self.token.take() else {
            return false;
        };
        editor.replace_token(&token, &candidate.text);
        self.candidates.clear();
        self.selected = 0;
        true
    }
}

/// Candidates for one editor token, without dynamic commands.
pub fn candidates_for(token: &str, start: usize, cwd: &Path) -> Vec<CompletionCandidate> {
    candidates_for_with(token, start, cwd, &[])
}

/// Candidates for one editor token plus dynamically discovered commands.
///
/// `/` only completes at the beginning of a line and `@` only at the beginning
/// of a whitespace-delimited token; a bracketed paste never calls this function.
pub fn candidates_for_with(
    token: &str,
    start: usize,
    cwd: &Path,
    extras: &[DynamicCommand],
) -> Vec<CompletionCandidate> {
    let candidates = if start == 0 && token.starts_with('/') {
        commands::command_candidates_with(token, extras)
    } else if let Some(query) = token.strip_prefix('@') {
        path_candidates(cwd, query)
    } else {
        Vec::new()
    };
    candidates.into_iter().take(MAX_CANDIDATES).collect()
}

/// Non-recursive path completion for the text after `@`.
///
/// Directories are returned with a trailing `/` so the next refresh lists
/// inside them.
pub fn path_candidates(cwd: &Path, query: &str) -> Vec<CompletionCandidate> {
    let (dir_part, base) = match query.rfind('/') {
        Some(index) => query.split_at(index + 1),
        None => ("", query),
    };

    let directory = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else {
        cwd.join(dir_part.trim_end_matches('/'))
    };

    let Ok(entries) = std::fs::read_dir(&directory) else {
        return Vec::new();
    };

    let mut candidates = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(base) {
                return None;
            }
            if name.starts_with('.') && !base.starts_with('.') {
                return None;
            }
            let is_dir = entry.metadata().map(|meta| meta.is_dir()).unwrap_or(false);
            let mut text = format!("@{dir_part}{name}");
            if is_dir {
                text.push('/');
            }
            Some(CompletionCandidate {
                text,
                description: if is_dir { "directory" } else { "file" }.to_string(),
            })
        })
        .collect::<Vec<_>>();

    candidates.sort_by(|left, right| left.text.cmp(&right.text));
    candidates.truncate(MAX_CANDIDATES);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("alpha.txt"), "a").unwrap();
        std::fs::write(dir.path().join("beta.txt"), "b").unwrap();
        std::fs::write(dir.path().join("with space.txt"), "s").unwrap();
        std::fs::write(dir.path().join(".hidden"), "h").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}").unwrap();
        std::fs::create_dir(dir.path().join(".config")).unwrap();
        std::fs::write(dir.path().join(".config").join("settings.json"), "{}").unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        dir
    }

    fn labels(candidates: &[CompletionCandidate]) -> Vec<&str> {
        candidates
            .iter()
            .map(|candidate| candidate.label())
            .collect()
    }

    #[test]
    fn slash_at_the_line_start_completes_commands() {
        let candidates = candidates_for("/mo", 0, Path::new("/nowhere"));
        assert_eq!(labels(&candidates), ["/model"]);
        assert_eq!(candidates[0].text, "/model ");

        assert!(candidates_for("/help x", 7, Path::new("/nowhere")).is_empty());
        assert!(candidates_for("/he", 1, Path::new("/nowhere")).is_empty());
        assert!(candidates_for("/zz", 0, Path::new("/nowhere")).is_empty());
    }

    #[test]
    fn at_completes_paths_relative_to_the_cwd() {
        let tree = tree();
        let candidates = candidates_for("@", 0, tree.path());
        let found = labels(&candidates);
        assert!(found.contains(&"@alpha.txt"));
        assert!(found.contains(&"@docs/"));
        assert!(!found.contains(&"@.hidden"));

        let candidates = candidates_for("@sr", 0, tree.path());
        assert_eq!(labels(&candidates), ["@src/"]);

        let candidates = candidates_for("@src/", 0, tree.path());
        assert_eq!(labels(&candidates), ["@src/main.rs"]);

        let candidates = candidates_for("@*.txt", 0, tree.path());
        assert!(candidates.is_empty());
    }

    #[test]
    fn at_completes_dot_relative_and_nested_paths() {
        let tree = tree();

        let candidates = candidates_for("@./", 0, tree.path());
        let found = labels(&candidates);
        assert!(found.contains(&"@./alpha.txt"));
        assert!(found.contains(&"@./docs/"));

        let candidates = candidates_for("@./sr", 0, tree.path());
        assert_eq!(labels(&candidates), ["@./src/"]);

        let candidates = candidates_for("@src/", 0, tree.path());
        assert_eq!(labels(&candidates), ["@src/main.rs"]);
        assert_eq!(candidates[0].description, "file");

        // Leaving the trailing slash off still completes inside the directory
        // once the prefix is unambiguous.
        let candidates = candidates_for("@src/m", 0, tree.path());
        assert_eq!(labels(&candidates), ["@src/main.rs"]);
    }

    #[test]
    fn at_completes_hidden_entries_and_names_with_spaces() {
        let tree = tree();

        let candidates = candidates_for("@.h", 0, tree.path());
        assert_eq!(labels(&candidates), ["@.hidden"]);

        let candidates = candidates_for("@.c", 0, tree.path());
        assert_eq!(labels(&candidates), ["@.config/"]);

        let candidates = candidates_for("@with", 0, tree.path());
        assert_eq!(labels(&candidates), ["@with space.txt"]);
    }

    #[test]
    fn at_candidates_are_capped_and_sorted() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..8 {
            std::fs::write(dir.path().join(format!("f{index}.txt")), "x").unwrap();
        }
        let candidates = candidates_for("@", 0, dir.path());
        assert_eq!(candidates.len(), MAX_CANDIDATES);
        assert_eq!(
            labels(&candidates),
            ["@f0.txt", "@f1.txt", "@f2.txt", "@f3.txt", "@f4.txt"]
        );
    }

    #[test]
    fn slash_completion_still_wins_at_the_line_start() {
        let tree = tree();
        // A `/` at the line start is a command, even though the directory has
        // entries whose names could match a path query.
        let candidates = candidates_for("/mo", 0, tree.path());
        assert_eq!(labels(&candidates), ["/model"]);

        // The same prefix after `@` is a path, never a command.
        let candidates = candidates_for("@mo", 0, tree.path());
        assert!(candidates.is_empty());
    }

    #[test]
    fn path_completion_reads_directories_but_never_files() {
        let tree = tree();
        // A query naming an existing file returns only entries in the cwd that
        // share the prefix; completion never opens or parses the file.
        std::fs::write(tree.path().join("alpha.txt"), "not a directory").unwrap();
        assert!(candidates_for("@alpha.txt/", 0, tree.path()).is_empty());
        assert!(candidates_for("@missing/", 0, tree.path()).is_empty());
    }

    #[test]
    fn candidates_are_capped_at_five() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..8 {
            std::fs::write(dir.path().join(format!("f{index}.txt")), "x").unwrap();
        }
        let candidates = candidates_for("@", 0, dir.path());
        assert_eq!(candidates.len(), MAX_CANDIDATES);
    }

    #[test]
    fn dynamic_skill_commands_appear_only_when_registered() {
        let mut editor = Editor::new();
        editor.set_text("/skill:");
        let extras = vec![DynamicCommand {
            name: "skill:code-review".to_string(),
            description: "Review the changes.".to_string(),
        }];

        let mut completion = CompletionState::new();
        completion.set_extras(extras.clone());
        completion.refresh(&editor, Path::new("/nowhere"));
        assert_eq!(labels(completion.candidates()), ["/skill:code-review"]);
        assert_eq!(completion.candidates()[0].text, "/skill:code-review ");
        assert_eq!(
            completion.candidates()[0].description,
            "Review the changes."
        );

        // `enableSkillCommands: false` leaves the extras empty, so manual
        // `/skill:` input has no completion.
        let mut disabled = CompletionState::new();
        disabled.refresh(&editor, Path::new("/nowhere"));
        assert!(disabled.is_empty());
        assert_eq!(
            candidates_for_with("/skill:", 0, Path::new("/nowhere"), &[]),
            []
        );
    }

    #[test]
    fn prompt_template_commands_complete_until_they_are_disabled() {
        let extras = vec![DynamicCommand {
            name: "greet".to_string(),
            description: "Say hello.".to_string(),
        }];

        let candidates = candidates_for_with("/gr", 0, Path::new("/nowhere"), &extras);
        assert_eq!(labels(&candidates), ["/greet"]);
        assert_eq!(candidates[0].text, "/greet ");
        assert_eq!(candidates[0].description, "Say hello.");

        // `--no-prompt-templates` loads no templates, leaving the extras empty.
        assert!(candidates_for_with("/gr", 0, Path::new("/nowhere"), &[]).is_empty());
    }

    #[test]
    fn dynamic_candidates_are_capped_with_the_builtins() {
        let extras = (0..8)
            .map(|index| DynamicCommand {
                name: format!("skill:s{index}"),
                description: "skill".to_string(),
            })
            .collect::<Vec<_>>();

        let candidates = candidates_for_with("/", 0, Path::new("/nowhere"), &extras);
        assert_eq!(candidates.len(), MAX_CANDIDATES);
        assert_eq!(candidates[0].text, "/help ");
    }

    #[test]
    fn prefix_hits_survive_the_five_row_cap_when_fuzzy_hits_follow() {
        let extras = ["marker", "memo", "micro", "mute", "maze"]
            .iter()
            .map(|name| DynamicCommand {
                name: name.to_string(),
                description: "prefix hit".to_string(),
            })
            .collect::<Vec<_>>();

        // Six prefix hits (`model` plus five extras) outrank the builtin fuzzy
        // hits for `/m` (`compact`, `name`, `resume`), so the cap cuts the
        // fuzzy tail rather than a prefix row.
        let ranked = commands::command_candidates_with("/m", &extras);
        assert!(ranked.len() > MAX_CANDIDATES);
        assert_eq!(
            labels(&ranked[..6]),
            ["/model", "/marker", "/memo", "/micro", "/mute", "/maze"]
        );
        assert!(labels(&ranked[6..]).contains(&"/compact"));

        let candidates = candidates_for_with("/m", 0, Path::new("/nowhere"), &extras);
        assert_eq!(candidates.len(), MAX_CANDIDATES);
        assert_eq!(candidates, ranked[..MAX_CANDIDATES]);
    }

    #[test]
    fn accepting_a_command_replaces_the_token_and_leaves_a_space() {
        let mut editor = Editor::new();
        editor.set_text("/he");
        let mut completion = CompletionState::new();
        completion.refresh(&editor, Path::new("/nowhere"));
        assert!(completion.accept(&mut editor));
        assert_eq!(editor.text(), "/help ");
        assert!(completion.is_empty());
    }

    #[test]
    fn accepting_a_path_replaces_only_the_at_token() {
        let tree = tree();
        let mut editor = Editor::new();
        editor.set_text("look at @al");
        let mut completion = CompletionState::new();
        completion.refresh(&editor, tree.path());
        assert!(completion.accept(&mut editor));
        assert_eq!(editor.text(), "look at @alpha.txt");
    }

    #[test]
    fn selection_is_stable_across_refreshes_and_wraps() {
        let tree = tree();
        let mut editor = Editor::new();
        editor.set_text("@");
        let mut completion = CompletionState::new();
        completion.refresh(&editor, tree.path());
        let count = completion.len();
        assert!(count >= 3);

        completion.next();
        let selected = completion.candidates()[completion.selected()].text.clone();
        completion.refresh(&editor, tree.path());
        assert_eq!(
            completion.candidates()[completion.selected()].text,
            selected
        );

        for _ in 0..count {
            completion.next();
        }
        assert_eq!(completion.selected(), 1);
        completion.previous();
        assert_eq!(completion.selected(), 0);
        completion.previous();
        assert_eq!(completion.selected(), count - 1);
    }

    #[test]
    fn clearing_removes_candidates_and_accept_does_nothing() {
        let mut editor = Editor::new();
        editor.set_text("/he");
        let mut completion = CompletionState::new();
        completion.refresh(&editor, Path::new("/nowhere"));
        completion.clear();
        assert!(!completion.accept(&mut editor));
        assert_eq!(editor.text(), "/he");
    }
}

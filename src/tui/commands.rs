//! Slash-command parsing, command completion metadata, and model matching
//! (spec sections 11.8 and 11.9).
//!
//! Everything here is pure: the terminal event loop classifies input with
//! [`classify`] before it decides whether a message reaches the session or the
//! provider. `/tree`, `/fork`, `/clone`, `/share`, `/export`, `/copy`, and
//! `/debug` are recognized only so the UI can report them as unsupported.

use crate::model::ThinkingLevel;
pub use crate::model::resolve::{ModelMatchError, find_model};
use crate::prompt::DynamicCommand;
use crate::prompt::skills::Skill;
use crate::prompt::templates::PromptTemplate;

/// One slash command that is implemented in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    pub name: &'static str,
    pub description: &'static str,
}

/// Commands shown by `/help` and offered by command completion.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "help",
        description: "list commands and keyboard shortcuts",
    },
    CommandSpec {
        name: "model",
        description: "list models or switch to a model pattern",
    },
    CommandSpec {
        name: "thinking",
        description: "set the thinking level",
    },
    CommandSpec {
        name: "new",
        description: "start a new session in this directory",
    },
    CommandSpec {
        name: "resume",
        description: "resume a session from this directory",
    },
    CommandSpec {
        name: "name",
        description: "set the session name",
    },
    CommandSpec {
        name: "session",
        description: "show session information",
    },
    CommandSpec {
        name: "compact",
        description: "summarize older context; optional focus",
    },
    CommandSpec {
        name: "reload",
        description: "reload settings, skills, prompts, and AGENTS.md",
    },
    CommandSpec {
        name: "trust",
        description: "save a trust decision for this project",
    },
    CommandSpec {
        name: "quit",
        description: "exit picro",
    },
    CommandSpec {
        name: "exit",
        description: "exit picro",
    },
];

/// Commands that this build recognizes but does not implement.
pub const UNSUPPORTED: &[&str] = &["tree", "fork", "clone", "share", "export", "copy", "debug"];

/// A parsed slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Model(Option<String>),
    Thinking(Option<String>),
    New,
    Resume,
    Name(Option<String>),
    Session,
    Compact(Option<String>),
    /// `/reload`: reload settings, skills, prompt templates, and context files.
    Reload,
    /// `/trust`: save a trusted decision for the current directory.
    Trust,
    /// `/skill:<name> [args]`: load a skill file as a user message.
    Skill {
        name: String,
        args: Option<String>,
    },
    Quit,
    Unsupported(String),
    Unknown(String),
}

/// Classified user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A normal message for the model.
    Prompt(String),
    /// A slash command; never sent to the model.
    Command(Command),
    /// `!command` (`into_context`) or `!!command`.
    Shell { command: String, into_context: bool },
}

/// Classify one submitted editor buffer.
///
/// Slash commands and `!` commands must be a single line that starts at the
/// first column. Anything else is a normal prompt.
pub fn classify(text: &str) -> Input {
    if !text.contains('\n') {
        if let Some(rest) = text.strip_prefix("!!") {
            return Input::Shell {
                command: rest.to_string(),
                into_context: false,
            };
        }
        if let Some(rest) = text.strip_prefix('!') {
            return Input::Shell {
                command: rest.to_string(),
                into_context: true,
            };
        }
        if let Some(rest) = text.strip_prefix('/') {
            return Input::Command(parse_command(rest));
        }
    }
    Input::Prompt(text.to_string())
}

fn parse_command(rest: &str) -> Command {
    let (name, arguments) = match rest.split_once(char::is_whitespace) {
        Some((name, arguments)) => (name, arguments.trim()),
        None => (rest, ""),
    };
    let argument = (!arguments.is_empty()).then(|| arguments.to_string());

    if let Some(skill) = name.strip_prefix("skill:") {
        return Command::Skill {
            name: skill.to_string(),
            args: argument,
        };
    }

    match name {
        "help" => Command::Help,
        "model" => Command::Model(argument),
        "thinking" => Command::Thinking(argument),
        "new" => Command::New,
        "resume" => Command::Resume,
        "name" => Command::Name(argument),
        "session" => Command::Session,
        "compact" => Command::Compact(argument),
        "reload" => Command::Reload,
        "trust" => Command::Trust,
        "quit" | "exit" => Command::Quit,
        name if UNSUPPORTED.contains(&name) => Command::Unsupported(name.to_string()),
        name => Command::Unknown(name.to_string()),
    }
}

/// Command completion candidates for a token starting with `/`.
pub fn command_candidates(token: &str) -> Vec<CompletionCandidate> {
    command_candidates_with(token, &[])
}

/// Built-in and dynamically discovered candidates for a `/` token.
///
/// Built-ins and [`DynamicCommand`] extras (skills now, prompt templates
/// later) share one ranking rule, applied case-insensitively:
///
/// 1. Prefix hits in declaration/registration order, builtins first.
/// 2. Remaining subsequence hits, mixed, ordered by [`super::fuzzy::score`]
///    and then by the lowercased name.
///
/// A name appears at most once, and the prefix group wins. Sorting happens
/// here because the completion layer truncates to its five-row cap afterwards.
///
/// An empty prefix (just `/`) short-circuits: no scoring and no reordering, so
/// the list stays in builtin declaration order followed by dynamic
/// registration order.
pub fn command_candidates_with(token: &str, extras: &[DynamicCommand]) -> Vec<CompletionCandidate> {
    let prefix = token.strip_prefix('/').unwrap_or(token).to_lowercase();

    let all = COMMANDS
        .iter()
        .map(|command| (command.name, command.description))
        .chain(
            extras
                .iter()
                .map(|command| (command.name.as_str(), command.description.as_str())),
        )
        .collect::<Vec<_>>();

    if prefix.is_empty() {
        return all
            .into_iter()
            .map(|(name, description)| candidate(name, description))
            .collect();
    }

    let mut seen: Vec<String> = Vec::new();
    let mut ranked: Vec<(&str, &str)> = Vec::new();
    for (name, description) in all.iter().copied() {
        let key = name.to_lowercase();
        if key.starts_with(&prefix) && !seen.contains(&key) {
            seen.push(key);
            ranked.push((name, description));
        }
    }

    let mut fuzzy = all
        .iter()
        .copied()
        .filter(|(name, _)| !seen.contains(&name.to_lowercase()))
        .filter_map(|(name, description)| {
            let key = name.to_lowercase();
            super::fuzzy::score(&prefix, name).map(|score| (score, key, name, description))
        })
        .collect::<Vec<_>>();
    fuzzy.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    for (_, key, name, description) in fuzzy {
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        ranked.push((name, description));
    }

    ranked
        .into_iter()
        .map(|(name, description)| candidate(name, description))
        .collect()
}

fn candidate(name: &str, description: &str) -> CompletionCandidate {
    CompletionCandidate {
        // A trailing space lets the user type arguments immediately.
        text: format!("/{name} "),
        description: description.to_string(),
    }
}

/// Dynamic command candidates for the current run: skills (when
/// `enableSkillCommands` is on) followed by prompt templates.
///
/// `enableSkillCommands: false` hides skills from completion but does not
/// disable `/skill:<name>` typed by hand. `--no-prompt-templates` leaves
/// `templates` empty, which hides them here as well.
pub fn resource_candidates(
    skills: &[Skill],
    templates: &[PromptTemplate],
    enable_skill_commands: bool,
) -> Vec<DynamicCommand> {
    let mut candidates = if enable_skill_commands {
        crate::prompt::skills::command_candidates(skills)
    } else {
        Vec::new()
    };
    candidates.extend(crate::prompt::templates::command_candidates(templates));
    candidates
}

/// One completion overlay candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    /// Replacement text for the current editor token.
    pub text: String,
    /// One-line description shown next to the candidate.
    pub description: String,
}

impl CompletionCandidate {
    /// Candidate text without the trailing argument space.
    pub fn label(&self) -> &str {
        self.text.trim_end()
    }
}

/// The next thinking level in the `Shift+Tab` cycle.
pub fn next_thinking(current: ThinkingLevel) -> ThinkingLevel {
    let index = ThinkingLevel::ALL
        .iter()
        .position(|level| *level == current)
        .unwrap_or(0);
    ThinkingLevel::ALL[(index + 1) % ThinkingLevel::ALL.len()]
}

/// `/help` output: implemented commands plus keyboard shortcuts.
pub fn help_lines() -> Vec<String> {
    let mut lines = vec!["commands:".to_string()];
    for command in COMMANDS {
        lines.push(format!("  /{:<10} {}", command.name, command.description));
    }
    lines.push(format!("  /{:<10} not supported", UNSUPPORTED.join(", /")));
    lines.push("  /skill:<name> [args]  load a skill's SKILL.md as a user message".to_string());
    lines.push("  /<name> [args]  expand a prompt template from prompts/".to_string());
    lines.push("shortcuts:".to_string());
    lines.push(
        "  Enter send · Ctrl+J newline · Tab complete · Esc abort · Ctrl+C exit · Ctrl+D exit"
            .to_string(),
    );
    lines.push(
        "  Ctrl+O expand tool output · Ctrl+T toggle thinking · Ctrl+L models · Shift+Tab thinking level"
            .to_string(),
    );
    lines
}

/// Human-readable thinking level list for error messages.
pub fn thinking_levels() -> String {
    ThinkingLevel::names()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_distinguished_from_commands_and_shell_input() {
        assert_eq!(
            classify("hello\nworld"),
            Input::Prompt("hello\nworld".to_string())
        );
        assert_eq!(classify(" /help"), Input::Prompt(" /help".to_string()));
        assert_eq!(classify("/help"), Input::Command(Command::Help));
        assert_eq!(
            classify("/model gpt-5.1"),
            Input::Command(Command::Model(Some("gpt-5.1".to_string())))
        );
        assert_eq!(
            classify("/model   gpt-5.1  "),
            Input::Command(Command::Model(Some("gpt-5.1".to_string())))
        );
        assert_eq!(classify("/model"), Input::Command(Command::Model(None)));
        assert_eq!(
            classify("/thinking high"),
            Input::Command(Command::Thinking(Some("high".to_string())))
        );
        assert_eq!(
            classify("/thinking"),
            Input::Command(Command::Thinking(None))
        );
        assert_eq!(
            classify("/name my session"),
            Input::Command(Command::Name(Some("my session".to_string())))
        );
        assert_eq!(classify("/compact"), Input::Command(Command::Compact(None)));
        assert_eq!(
            classify("/compact  focus on the failing tests  "),
            Input::Command(Command::Compact(Some(
                "focus on the failing tests".to_string()
            )))
        );
        assert_eq!(classify("/quit"), Input::Command(Command::Quit));
        assert_eq!(classify("/exit"), Input::Command(Command::Quit));
        assert_eq!(classify("/reload"), Input::Command(Command::Reload));
        assert_eq!(classify("/trust"), Input::Command(Command::Trust));
    }

    #[test]
    fn skill_commands_are_parsed_with_optional_arguments() {
        assert_eq!(
            classify("/skill:code-review"),
            Input::Command(Command::Skill {
                name: "code-review".to_string(),
                args: None
            })
        );
        assert_eq!(
            classify("/skill:code-review since main"),
            Input::Command(Command::Skill {
                name: "code-review".to_string(),
                args: Some("since main".to_string())
            })
        );
        // A bare `/skill` is not a skill command.
        assert_eq!(
            classify("/skill"),
            Input::Command(Command::Unknown("skill".to_string()))
        );
    }

    #[test]
    fn unsupported_and_unknown_commands_are_classified() {
        for name in ["tree", "fork", "clone", "share", "export", "copy", "debug"] {
            assert_eq!(
                classify(&format!("/{name}")),
                Input::Command(Command::Unsupported(name.to_string()))
            );
        }
        assert_eq!(
            classify("/nope"),
            Input::Command(Command::Unknown("nope".to_string()))
        );
    }

    #[test]
    fn shell_commands_select_their_context_behavior() {
        assert_eq!(
            classify("!echo hi"),
            Input::Shell {
                command: "echo hi".to_string(),
                into_context: true
            }
        );
        assert_eq!(
            classify("!!echo hi"),
            Input::Shell {
                command: "echo hi".to_string(),
                into_context: false
            }
        );
        assert_eq!(
            classify("!echo one\necho two"),
            Input::Prompt("!echo one\necho two".to_string())
        );
    }

    #[test]
    fn help_mentions_skill_commands() {
        assert!(help_lines().join("\n").contains("/skill:<name>"));
    }

    #[test]
    fn help_lists_every_implemented_command_and_the_shortcuts() {
        let text = help_lines().join("\n");
        for command in COMMANDS {
            assert!(text.contains(command.name), "missing {}", command.name);
        }
        for unsupported in UNSUPPORTED {
            assert!(text.contains(unsupported), "missing {unsupported}");
        }
        assert!(text.contains("Ctrl+O"));
        assert!(text.contains("Ctrl+T"));
        assert!(text.contains("Ctrl+L"));
        assert!(text.contains("Shift+Tab"));
        assert!(text.contains("Tab complete"));
    }

    #[test]
    fn trust_is_offered_by_help_and_completion() {
        assert!(help_lines().join("\n").contains("/trust"));
        // `/tr` is a prefix hit, so the fuzzy group never outranks it.
        assert_eq!(candidates_for_prefix("/tr", &[]), ["/trust "]);
    }

    #[test]
    fn prefix_hits_lead_and_fuzzy_hits_follow_for_builtins_and_extras() {
        let extras = vec![
            DynamicCommand {
                name: "skill:code-review".to_string(),
                description: "Review the changes.".to_string(),
            },
            DynamicCommand {
                name: "skill:deploy".to_string(),
                description: "Deploy the app.".to_string(),
            },
        ];

        // Prefix hits keep the builtin/dynamic registration order.
        let candidates = command_candidates_with("/skill:", &extras);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.text.as_str())
                .collect::<Vec<_>>(),
            ["/skill:code-review ", "/skill:deploy "]
        );
        assert_eq!(candidates[0].description, "Review the changes.");

        // Builtins come first and keep their order.
        let candidates = command_candidates_with("/", &extras);
        assert_eq!(candidates[0].text, "/help ");
        assert!(candidates.iter().any(|c| c.text == "/skill:deploy "));
        assert!(command_candidates_with("/zz", &extras).is_empty());

        // Builtins now fall back to the fuzzy group too: neither `/cmp` nor
        // `/nw` is a prefix of the command they name.
        assert!(!"compact".starts_with("cmp"));
        assert!(
            command_candidates("/cmp")
                .iter()
                .any(|candidate| candidate.text == "/compact ")
        );
        assert!(!"new".starts_with("nw"));
        assert!(
            command_candidates("/nw")
                .iter()
                .any(|candidate| candidate.text == "/new ")
        );
    }

    #[test]
    fn command_completion_filters_and_adds_an_argument_space() {
        let candidates = command_candidates("/mo");
        // Fuzzy hits may follow `/model`, but never outrank it.
        assert!(!candidates.is_empty());
        assert_eq!(candidates[0].text, "/model ");
        assert_eq!(candidates[0].label(), "/model");
        assert!(candidates[0].description.contains("model"));

        assert!(command_candidates("/").len() >= COMMANDS.len());
        assert!(command_candidates("/zz").is_empty());
    }

    fn template(name: &str, description: &str) -> PromptTemplate {
        PromptTemplate {
            name: name.to_string(),
            description: description.to_string(),
            argument_hint: None,
            content: String::new(),
            path: std::path::PathBuf::from(format!("/prompts/{name}.md")),
        }
    }

    #[test]
    fn skill_candidates_respect_enable_skill_commands() {
        let skills = vec![Skill {
            name: "code-review".to_string(),
            description: "Review the changes.".to_string(),
            location: std::path::PathBuf::from("/skills/code-review/SKILL.md"),
            disable_model_invocation: true,
        }];
        let templates = vec![template("greet", "Say hello.")];

        let candidates = resource_candidates(&skills, &templates, true);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.name.as_str())
                .collect::<Vec<_>>(),
            ["skill:code-review", "greet"]
        );
        assert_eq!(candidates[1].description, "Say hello.");

        // Disabled only removes completion; `/skill:` typing still parses.
        let candidates = resource_candidates(&skills, &templates, false);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.name.as_str())
                .collect::<Vec<_>>(),
            ["greet"]
        );
        assert!(matches!(
            classify("/skill:code-review"),
            Input::Command(Command::Skill { .. })
        ));
    }

    #[test]
    fn prompt_templates_appear_in_completion_and_no_prompt_templates_hides_them() {
        let templates = vec![
            template("greet", "Say hello."),
            template("review", "Review the changes."),
        ];

        let candidates = command_candidates_with("/", &resource_candidates(&[], &templates, true));
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate.text == "/greet ")
        );
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate.text == "/review ")
        );

        // `--no-prompt-templates` loads no templates, so nothing is offered.
        let hidden = resource_candidates(&[], &[], true);
        assert!(
            command_candidates_with("/", &hidden)
                .iter()
                .all(|candidate| {
                    !candidate.text.starts_with("/greet") && !candidate.text.starts_with("/review")
                })
        );
        assert_eq!(
            candidates_for_prefix("/gr", &resource_candidates(&[], &templates, true)),
            ["/greet "]
        );
    }

    fn candidates_for_prefix(prefix: &str, extras: &[DynamicCommand]) -> Vec<String> {
        command_candidates_with(prefix, extras)
            .into_iter()
            .map(|candidate| candidate.text)
            .collect()
    }

    fn labels_for_prefix(prefix: &str, extras: &[DynamicCommand]) -> Vec<String> {
        command_candidates_with(prefix, extras)
            .into_iter()
            .map(|candidate| candidate.label().to_string())
            .collect()
    }

    fn skill_extras() -> Vec<DynamicCommand> {
        vec![
            DynamicCommand {
                name: "skill:simplified-technical-chinese".to_string(),
                description: "Write simplified technical Chinese.".to_string(),
            },
            DynamicCommand {
                name: "skill:code-review".to_string(),
                description: "Review the changes.".to_string(),
            },
            DynamicCommand {
                name: "greet".to_string(),
                description: "Say hello.".to_string(),
            },
        ]
    }

    #[test]
    fn dynamic_commands_fall_back_to_fuzzy_matching() {
        let extras = skill_extras();

        // `/sim` is not a prefix of `skill:simplified-technical-chinese` but is
        // a subsequence of it, and the `skill:` colon makes it the first hit.
        let candidates = command_candidates_with("/sim", &extras);
        assert!(!candidates.is_empty());
        assert!(
            candidates[0].text.starts_with("/skill:"),
            "{:?}",
            candidates
        );
        assert_eq!(candidates[0].text, "/skill:simplified-technical-chinese ");
        assert_eq!(
            candidates[0].description,
            "Write simplified technical Chinese."
        );

        assert_eq!(
            labels_for_prefix("/simp", &extras),
            ["/skill:simplified-technical-chinese"]
        );
    }

    #[test]
    fn prefix_hits_precede_fuzzy_hits_without_duplicates() {
        let extras = vec![
            DynamicCommand {
                name: "grep-check".to_string(),
                description: "Search the tree.".to_string(),
            },
            DynamicCommand {
                name: "greet".to_string(),
                description: "Say hello.".to_string(),
            },
            DynamicCommand {
                name: "big-red".to_string(),
                description: "Scattered fuzzy hit.".to_string(),
            },
            DynamicCommand {
                name: "skill:greet-helper".to_string(),
                description: "Boundary fuzzy hit.".to_string(),
            },
        ];

        // Group 1 keeps the registration order; group 2 follows by score, so
        // the `skill:` boundary hit beats the scattered `big-red`.
        assert_eq!(
            labels_for_prefix("/gr", &extras),
            ["/grep-check", "/greet", "/skill:greet-helper", "/big-red"]
        );

        let candidates = command_candidates_with("/gr", &extras);
        let mut labels = candidates
            .iter()
            .map(|candidate| candidate.label().to_string())
            .collect::<Vec<_>>();
        let total = labels.len();
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), total, "duplicate candidates: {candidates:?}");

        // A dynamic command that shadows a builtin is offered only once.
        let shadow = vec![DynamicCommand {
            name: "model".to_string(),
            description: "shadowed builtin".to_string(),
        }];
        assert_eq!(labels_for_prefix("/mo", &shadow), ["/model"]);
    }

    #[test]
    fn a_single_letter_prefix_keeps_the_best_prefix_hit_first() {
        // `/m` also matches `compact`, `name`, and `resume` as a subsequence;
        // the prefix hit still leads, and the rest follow by score then name.
        assert_eq!(
            labels_for_prefix("/m", &[]),
            ["/model", "/compact", "/name", "/resume"]
        );
    }

    #[test]
    fn slash_alone_lists_builtins_then_dynamic_commands_in_registration_order() {
        assert_eq!(
            labels_for_prefix("/", &skill_extras()),
            [
                "/help",
                "/model",
                "/thinking",
                "/new",
                "/resume",
                "/name",
                "/session",
                "/compact",
                "/reload",
                "/trust",
                "/quit",
                "/exit",
                "/skill:simplified-technical-chinese",
                "/skill:code-review",
                "/greet",
            ]
        );
    }

    #[test]
    fn an_empty_or_unknown_prefix_keeps_the_old_candidate_list() {
        let extras = skill_extras();

        let expected = COMMANDS
            .iter()
            .map(|command| format!("/{} ", command.name))
            .chain(extras.iter().map(|command| format!("/{} ", command.name)))
            .collect::<Vec<_>>();
        assert_eq!(candidates_for_prefix("/", &extras), expected);
        assert_eq!(
            candidates_for_prefix("/", &[]),
            COMMANDS
                .iter()
                .map(|command| format!("/{} ", command.name))
                .collect::<Vec<_>>()
        );

        assert!(command_candidates_with("/zz", &extras).is_empty());
    }

    #[test]
    fn command_completion_ignores_case_for_builtins_and_extras() {
        let extras = skill_extras();

        assert_eq!(labels_for_prefix("/MO", &[]), ["/model"]);
        assert_eq!(labels_for_prefix("/Mo", &[]), labels_for_prefix("/mo", &[]));
        assert_eq!(
            candidates_for_prefix("/SKILL:S", &extras),
            candidates_for_prefix("/skill:s", &extras)
        );
        assert!(!candidates_for_prefix("/SKILL:S", &extras).is_empty());
        assert_eq!(
            labels_for_prefix("/SIM", &extras),
            ["/skill:simplified-technical-chinese"]
        );
    }

    #[test]
    fn thinking_cycles_through_every_level_and_wraps() {
        assert_eq!(next_thinking(ThinkingLevel::Off), ThinkingLevel::Minimal);
        assert_eq!(next_thinking(ThinkingLevel::High), ThinkingLevel::Xhigh);
        assert_eq!(next_thinking(ThinkingLevel::Max), ThinkingLevel::Off);
    }
}

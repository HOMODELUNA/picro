//! Slash-command parsing, command completion metadata, and model matching
//! (spec sections 11.8 and 11.9).
//!
//! Everything here is pure: the terminal event loop classifies input with
//! [`classify`] before it decides whether a message reaches the session or the
//! provider. `/tree`, `/fork`, `/clone`, `/share`, `/export`, `/copy`, and
//! `/debug` are recognized only so the UI can report them as unsupported.

use std::fmt;

use crate::model::{Model, ThinkingLevel};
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
/// Built-ins keep their order; [`DynamicCommand`] extras (skills now, prompt
/// templates later) follow. The completion layer applies the five-row cap.
pub fn command_candidates_with(token: &str, extras: &[DynamicCommand]) -> Vec<CompletionCandidate> {
    let prefix = token.strip_prefix('/').unwrap_or(token);
    let builtin = COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(prefix))
        .map(|command| CompletionCandidate {
            // A trailing space lets the user type arguments immediately.
            text: format!("/{} ", command.name),
            description: command.description.to_string(),
        });
    let dynamic = extras
        .iter()
        .filter(|command| command.name.starts_with(prefix))
        .map(|command| CompletionCandidate {
            text: format!("/{} ", command.name),
            description: command.description.clone(),
        });
    builtin.chain(dynamic).collect()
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

/// Why a model pattern did not resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelMatchError {
    NoMatch,
    Ambiguous(Vec<String>),
}

impl fmt::Display for ModelMatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMatch => f.write_str("no matching model"),
            Self::Ambiguous(models) => write!(
                f,
                "multiple models match: {}; use provider/model",
                models.join(", ")
            ),
        }
    }
}

/// Resolve a `/model` pattern against the filtered model list.
///
/// Exact `provider/id` wins, then an exact bare ID, then a unique
/// case-insensitive substring match on the ID, name, or qualified ID.
pub fn find_model<'a>(models: &'a [Model], pattern: &str) -> Result<&'a Model, ModelMatchError> {
    if let Some((provider, id)) = pattern.split_once('/') {
        if let Some(model) = models
            .iter()
            .find(|model| model.provider == provider && model.id == id)
        {
            return Ok(model);
        }
    }

    let exact = models
        .iter()
        .filter(|model| model.id == pattern)
        .collect::<Vec<_>>();
    match exact.len() {
        1 => return Ok(exact[0]),
        count if count > 1 => return Err(ModelMatchError::Ambiguous(qualified(&exact))),
        _ => {}
    }

    let needle = pattern.to_lowercase();
    let fuzzy = models
        .iter()
        .filter(|model| {
            model.id.to_lowercase().contains(&needle)
                || model.name.to_lowercase().contains(&needle)
                || model.qualified_id().to_lowercase().contains(&needle)
        })
        .collect::<Vec<_>>();

    match fuzzy.len() {
        1 => Ok(fuzzy[0]),
        0 => Err(ModelMatchError::NoMatch),
        _ => Err(ModelMatchError::Ambiguous(qualified(&fuzzy))),
    }
}

fn qualified(models: &[&Model]) -> Vec<String> {
    models.iter().map(|model| model.qualified_id()).collect()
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
    use crate::model::{Api, Compat, Cost};

    fn model(provider: &str, id: &str) -> Model {
        Model {
            provider: provider.to_string(),
            id: id.to_string(),
            name: id.to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            headers: Default::default(),
            auth_header: None,
            reasoning: true,
            thinking_level_map: Default::default(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 1000,
            max_tokens: 100,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn models() -> Vec<Model> {
        vec![
            model("openai", "gpt-5.1"),
            model("openai", "gpt-5.1-mini"),
            model("local", "llama3"),
            model("alpha", "shared"),
            model("beta", "shared"),
        ]
    }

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
        assert!(
            command_candidates("/tr")
                .iter()
                .any(|candidate| candidate.text == "/trust ")
        );
    }

    #[test]
    fn dynamic_commands_follow_builtins_and_are_prefix_filtered() {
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

        let candidates = command_candidates_with("/skill:", &extras);
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.text.as_str())
                .collect::<Vec<_>>(),
            ["/skill:code-review ", "/skill:deploy "]
        );
        assert_eq!(candidates[0].description, "Review the changes.");

        // Built-ins come first and keep their order.
        let candidates = command_candidates_with("/", &extras);
        assert_eq!(candidates[0].text, "/help ");
        assert!(candidates.iter().any(|c| c.text == "/skill:deploy "));
        assert!(command_candidates_with("/zz", &extras).is_empty());
    }

    #[test]
    fn command_completion_filters_and_adds_an_argument_space() {
        let candidates = command_candidates("/mo");
        assert_eq!(candidates.len(), 1);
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

    #[test]
    fn model_matching_prefers_exact_then_unique_fuzzy_matches() {
        let models = models();
        assert_eq!(
            find_model(&models, "openai/gpt-5.1-mini")
                .unwrap()
                .qualified_id(),
            "openai/gpt-5.1-mini"
        );
        assert_eq!(
            find_model(&models, "llama3").unwrap().qualified_id(),
            "local/llama3"
        );
        assert_eq!(
            find_model(&models, "MINI").unwrap().qualified_id(),
            "openai/gpt-5.1-mini"
        );
        assert_eq!(
            find_model(&models, "missing"),
            Err(ModelMatchError::NoMatch)
        );
    }

    #[test]
    fn ambiguous_model_patterns_are_errors() {
        let models = models();
        match find_model(&models, "shared") {
            Err(ModelMatchError::Ambiguous(found)) => {
                assert_eq!(found, ["alpha/shared", "beta/shared"]);
            }
            other => panic!("expected ambiguity, got {other:?}"),
        }
        match find_model(&models, "gpt") {
            Err(ModelMatchError::Ambiguous(found)) => assert_eq!(found.len(), 2),
            other => panic!("expected ambiguity, got {other:?}"),
        }
    }

    #[test]
    fn thinking_cycles_through_every_level_and_wraps() {
        assert_eq!(next_thinking(ThinkingLevel::Off), ThinkingLevel::Minimal);
        assert_eq!(next_thinking(ThinkingLevel::High), ThinkingLevel::Xhigh);
        assert_eq!(next_thinking(ThinkingLevel::Max), ThinkingLevel::Off);
    }
}

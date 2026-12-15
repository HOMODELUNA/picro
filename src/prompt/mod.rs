//! System prompt construction (spec section 9).
//!
//! [`build`] renders the ordered sections described by the prompt spec:
//! `preamble`, `tools`, `rules`, `docs`, `addendum`, `project_context`,
//! `skills`, and `cwd`. The model section arrives with a later ticket. Empty
//! sections are omitted.

pub mod context_files;
pub mod docs;
pub mod skills;
pub mod templates;

use std::path::{Path, PathBuf};

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::provider::ToolDeclaration;

/// Preamble used when no `--system-prompt`/`SYSTEM.md` replacement exists.
pub const DEFAULT_PREAMBLE: &str = "You are a coding assistant running inside picro, a pi-compatible coding agent harness. Help users inspect files, run commands, and modify code.";

/// Trailing line of the `<tools>` section, with or without declarations.
pub const TOOLS_FOOTER: &str = "Additional tools may be available.";

/// A dynamically discovered slash command, offered by command completion.
///
/// Skills provide `skill:<name>` entries and prompt templates provide
/// `/<name>` entries without changing the completion seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicCommand {
    /// Command name without the leading `/`.
    pub name: String,
    /// One-line description shown next to the candidate.
    pub description: String,
}

/// The two rules that always close `<rules>`.
pub const FIXED_RULES: [&str; 2] = [
    "Be concise in your responses",
    "Show file paths clearly when working with files",
];

/// Inputs for [`build`].
#[derive(Debug, Clone)]
pub struct SystemPromptOptions {
    /// Replacement for [`DEFAULT_PREAMBLE`]; from `--system-prompt`.
    pub preamble: Option<String>,
    /// `--append-system-prompt` values, rendered into `<addendum>`.
    pub addendum: Vec<String>,
    /// Advertised tools, in selection order.
    pub tools: Vec<ToolDeclaration>,
    /// Current working directory.
    pub cwd: PathBuf,
    /// Documentation locations.
    pub docs: docs::DocsPaths,
    /// Loaded project context files, in injection order.
    pub project_context: Vec<context_files::ContextFile>,
    /// Loaded skills, in discovery order (spec section 9.7).
    pub skills: Vec<skills::Skill>,
}

/// Build the system prompt from CLI prompt flags and the selected tools.
///
/// Values of `--system-prompt`/`--append-system-prompt` are read as files when
/// the path exists and used literally otherwise. `tools` are the declarations in
/// selection order, so `<tools>` and `<rules>` describe only what the model can
/// actually call. `skills` are already loaded by the caller, which owns the
/// `--no-skills` and `settings.skills` decisions.
pub fn options_from_cli(
    cli: &Cli,
    tools: Vec<ToolDeclaration>,
    agent_dir: &Path,
    no_context_files: bool,
    skills: Vec<skills::Skill>,
    diagnostics: &mut Diagnostics,
) -> Result<SystemPromptOptions, AppError> {
    let cwd = current_dir()?;
    options_from_cli_at(
        cli,
        tools,
        agent_dir,
        &cwd,
        no_context_files,
        skills,
        diagnostics,
    )
}

/// Testable form of [`options_from_cli`] with an explicit working directory.
#[allow(clippy::too_many_arguments)]
pub fn options_from_cli_at(
    cli: &Cli,
    tools: Vec<ToolDeclaration>,
    agent_dir: &Path,
    cwd: &Path,
    no_context_files: bool,
    skills: Vec<skills::Skill>,
    diagnostics: &mut Diagnostics,
) -> Result<SystemPromptOptions, AppError> {
    let preamble = cli
        .system_prompt
        .as_deref()
        .map(resolve_text_or_file)
        .transpose()?;
    let addendum = cli
        .append_system_prompt
        .iter()
        .map(|value| resolve_text_or_file(value))
        .collect::<Result<Vec<_>, _>>()?;

    let project_context = if no_context_files {
        Vec::new()
    } else {
        context_files::discover(agent_dir, cwd, diagnostics)?
    };

    Ok(SystemPromptOptions {
        preamble,
        addendum,
        tools,
        cwd: cwd.to_path_buf(),
        docs: docs::resolve(),
        project_context,
        skills,
    })
}

/// Apply `SYSTEM.md` and `APPEND_SYSTEM.md` on top of CLI prompt options.
///
/// A trusted project's `.pi/SYSTEM.md`/`.pi/APPEND_SYSTEM.md` wins over the
/// agent-directory file, but explicit `--system-prompt`/`--append-system-prompt`
/// values win over both (spec sections 5.6 and 9.1/9.2). Untrusted projects
/// contribute no system files, so only the agent directory is considered.
pub fn apply_system_prompt_files(
    options: &mut SystemPromptOptions,
    agent_dir: &Path,
    cwd: &Path,
    project_trusted: bool,
) -> Result<(), AppError> {
    if options.preamble.is_none() {
        if let Some(path) = discover_system_file(agent_dir, cwd, "SYSTEM.md", project_trusted) {
            options.preamble = Some(read_system_file(&path)?);
        }
    }

    if options.addendum.is_empty() {
        if let Some(path) =
            discover_system_file(agent_dir, cwd, "APPEND_SYSTEM.md", project_trusted)
        {
            options.addendum.push(read_system_file(&path)?);
        }
    }

    Ok(())
}

fn discover_system_file(
    agent_dir: &Path,
    cwd: &Path,
    name: &str,
    project_trusted: bool,
) -> Option<PathBuf> {
    if project_trusted {
        let project = cwd.join(".pi").join(name);
        if project.is_file() {
            return Some(project);
        }
    }
    let agent = agent_dir.join(name);
    agent.is_file().then_some(agent)
}

fn read_system_file(path: &Path) -> Result<String, AppError> {
    std::fs::read_to_string(path)
        .map_err(|err| AppError::config(format!("cannot read {}: {err}", path.display())))
}

/// The process working directory, as an absolute path.
pub fn current_dir() -> Result<PathBuf, AppError> {
    std::env::current_dir()
        .map_err(|err| AppError::runtime(format!("cannot determine the current directory: {err}")))
}

/// Resolve a `<text|path>` argument: files win over literals.
pub fn resolve_text_or_file(value: &str) -> Result<String, AppError> {
    let path = Path::new(value);
    if path.is_file() {
        return std::fs::read_to_string(path)
            .map_err(|err| AppError::runtime(format!("cannot read {}: {err}", path.display())));
    }
    Ok(value.to_string())
}

/// Render the full system prompt as ordered, newline-separated sections.
pub fn build(options: &SystemPromptOptions) -> String {
    ordered_sections(options)
        .into_iter()
        .map(|(_, value)| value)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Individual sections as `(name, value)` pairs in prompt order, for the
/// session's system messages.
///
/// The values are exactly what [`build`] renders: the preamble without a tag and
/// every other section wrapped in its tag. Empty sections are omitted, so a
/// missing key means the section is not part of the prompt.
pub fn sections(options: &SystemPromptOptions) -> Vec<(String, String)> {
    ordered_sections(options)
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// Sections in prompt order: preamble, tools, rules, docs, addendum,
/// project_context, skills, cwd.
fn ordered_sections(options: &SystemPromptOptions) -> Vec<(&'static str, String)> {
    let mut sections: Vec<(&'static str, String)> = Vec::new();

    let preamble = options.preamble.as_deref().unwrap_or(DEFAULT_PREAMBLE);
    if !preamble.trim().is_empty() {
        sections.push(("preamble", preamble.trim_end().to_string()));
    }

    sections.push(("tools", tagged("tools", &render_tools(&options.tools))));
    sections.push(("rules", tagged("rules", &render_rules(&options.tools))));
    sections.push(("docs", tagged("docs", &docs::render(&options.docs))));

    let addendum = options
        .addendum
        .iter()
        .map(|text| text.trim_end())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !addendum.is_empty() {
        sections.push(("addendum", tagged("addendum", &addendum)));
    }

    if !options.project_context.is_empty() {
        sections.push((
            "project_context",
            tagged(
                "project_context",
                &context_files::render(&options.project_context),
            ),
        ));
    }

    let skills = skills::render(&options.skills);
    if !skills.is_empty() {
        sections.push(("skills", tagged("skills", &skills)));
    }

    let cwd = options.cwd.display().to_string();
    if !cwd.is_empty() {
        sections.push(("cwd", format!("<cwd>{cwd}</cwd>")));
    }

    sections
}

/// Wrap a section body in its tag.
fn tagged(name: &str, body: &str) -> String {
    format!("<{name}>\n{body}\n</{name}>")
}

/// Render the `<tools>` section body with each tool's short summary (spec
/// section 9.3); the long declaration description is provider-only.
pub fn render_tools(tools: &[ToolDeclaration]) -> String {
    let mut lines = tools
        .iter()
        .map(|tool| format!("- {}: {}", tool.name, tool.summary))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        lines.push("(none)".to_string());
    }
    lines.push(String::new());
    lines.push(TOOLS_FOOTER.to_string());
    lines.join("\n")
}

/// Render the `<rules>` section body.
pub fn render_rules(tools: &[ToolDeclaration]) -> String {
    let has = |name: &str| tools.iter().any(|tool| tool.name == name);
    let mut rules: Vec<&str> = Vec::new();
    let mut push = |rule: &'static str| {
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    };

    if !has("grep") && !has("find") && !has("ls") && has("bash") {
        push("Use bash for file operations like ls, rg, find");
    }
    if has("read") {
        push("Use read to examine files instead of cat or sed.");
    }
    if has("bash") {
        push("You can inspect PI_* environment variables for current model and session details.");
    }
    if has("edit") {
        push("Use edit for targeted changes. Batch changes to one file in a single call.");
        push(
            "Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.",
        );
    }
    if has("write") {
        push("Use write only for new files or complete rewrites.");
    }
    for rule in FIXED_RULES {
        push(rule);
    }

    rules
        .into_iter()
        .map(|rule| format!("- {rule}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> SystemPromptOptions {
        SystemPromptOptions {
            preamble: None,
            addendum: Vec::new(),
            tools: Vec::new(),
            cwd: PathBuf::from("/work"),
            docs: docs::DocsPaths::new("/opt/picro/docs"),
            project_context: Vec::new(),
            skills: Vec::new(),
        }
    }

    fn tool(name: &str, summary: &str, description: &str) -> ToolDeclaration {
        ToolDeclaration {
            name: name.to_string(),
            summary: summary.to_string(),
            description: description.to_string(),
            parameters: serde_json::json!({ "type": "object" }),
        }
    }

    #[test]
    fn no_tool_prompt_matches_the_spec_snapshot() {
        assert_eq!(
            build(&options()),
            "You are a coding assistant running inside picro, a pi-compatible coding agent harness. Help users inspect files, run commands, and modify code.\n\
             <tools>\n\
             (none)\n\
             \n\
             Additional tools may be available.\n\
             </tools>\n\
             <rules>\n\
             - Be concise in your responses\n\
             - Show file paths clearly when working with files\n\
             </rules>\n\
             <docs>\n\
             picro documentation:\n\
             - README: /opt/picro/README.md\n\
             - Additional docs: /opt/picro/docs\n\
             - When reading picro docs, resolve docs/... under Additional docs, not the current working directory\n\
             - picro v1 does not support pi TypeScript extensions, packages, themes, MCP, or RPC\n\
             </docs>\n\
             <cwd>/work</cwd>"
        );
    }

    #[test]
    fn a_custom_preamble_replaces_the_default() {
        let options = SystemPromptOptions {
            preamble: Some("You are a test harness.".to_string()),
            ..options()
        };
        let prompt = build(&options);
        assert!(prompt.starts_with("You are a test harness.\n<tools>"));
        assert!(!prompt.contains(DEFAULT_PREAMBLE));
    }

    #[test]
    fn an_empty_preamble_omits_the_section() {
        let options = SystemPromptOptions {
            preamble: Some("  \n".to_string()),
            ..options()
        };
        assert!(build(&options).starts_with("<tools>"));
    }

    #[test]
    fn addenda_are_rendered_between_docs_and_cwd() {
        let options = SystemPromptOptions {
            addendum: vec!["First.".to_string(), "Second.\n".to_string()],
            ..options()
        };
        let prompt = build(&options);
        assert!(prompt.contains("</docs>\n<addendum>\nFirst.\n\nSecond.\n</addendum>\n<cwd>"));
    }

    #[test]
    fn project_context_sits_between_addendum_and_cwd() {
        let options = SystemPromptOptions {
            preamble: Some("Preamble.".to_string()),
            addendum: vec!["Extra.".to_string()],
            project_context: vec![
                context_files::ContextFile {
                    path: PathBuf::from("/work/AGENTS.md"),
                    content: "Root.\n".to_string(),
                },
                context_files::ContextFile {
                    path: PathBuf::from("/work/pkg/CLAUDE.md"),
                    content: "Pkg.\nMore.\n".to_string(),
                },
            ],
            ..options()
        };

        assert!(build(&options).contains(
            "</addendum>\n\
             <project_context>\n\
             Project-specific instructions and guidelines:\n\
             \n\
             <project_instructions path=\"/work/AGENTS.md\">\n\
             Root.\n\
             </project_instructions>\n\
             \n\
             <project_instructions path=\"/work/pkg/CLAUDE.md\">\n\
             Pkg.\n\
             More.\n\
             </project_instructions>\n\
             </project_context>\n\
             <cwd>/work</cwd>"
        ));
    }

    fn demo_skill(name: &str, description: &str) -> skills::Skill {
        skills::Skill {
            name: name.to_string(),
            description: description.to_string(),
            location: PathBuf::from(format!("/skills/{name}/SKILL.md")),
            disable_model_invocation: false,
        }
    }

    #[test]
    fn skills_sit_between_project_context_and_cwd() {
        let options = SystemPromptOptions {
            project_context: vec![context_files::ContextFile {
                path: PathBuf::from("/work/AGENTS.md"),
                content: "Root.\n".to_string(),
            }],
            skills: vec![demo_skill("alpha", "First skill.")],
            ..options()
        };

        let keys = sections(&options)
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "preamble",
                "tools",
                "rules",
                "docs",
                "project_context",
                "skills",
                "cwd"
            ]
        );
        assert!(build(&options).contains("</project_context>\n<skills>"));
        assert!(build(&options).contains("</skills>\n<cwd>"));
    }

    #[test]
    fn skills_are_loaded_from_a_temporary_agent_and_project_tree() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        std::fs::create_dir_all(agent.join("skills/agent-skill")).unwrap();
        std::fs::create_dir_all(project.join(".pi/skills/project-skill")).unwrap();
        std::fs::write(
            agent.join("skills/agent-skill/SKILL.md"),
            "---\nname: agent-skill\ndescription: From the agent dir.\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(
            project.join(".pi/skills/project-skill/SKILL.md"),
            "---\nname: project-skill\ndescription: From the project.\n---\n\nBody.\n",
        )
        .unwrap();

        let mut diagnostics = Diagnostics::new();
        let skills = skills::load_with_home(
            &agent,
            &project,
            None,
            &[],
            &[],
            true,
            true,
            &mut diagnostics,
        );
        assert_eq!(skills.len(), 2);

        let cli = Cli::try_parse_normalized_from(["picro", "hi"]).unwrap();
        let options =
            options_from_cli(&cli, Vec::new(), &agent, true, skills, &mut diagnostics).unwrap();
        let prompt = build(&options);
        let location = std::fs::canonicalize(agent.join("skills/agent-skill/SKILL.md")).unwrap();

        let location2 =
            std::fs::canonicalize(project.join(".pi/skills/project-skill/SKILL.md")).unwrap();
        let expected = format!(
            "<skills>\n\
             The following skills provide specialized instructions for specific tasks.\n\
             Use the read tool to load a skill's file when the task matches its description.\n\
             Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.\n\
             \n\
             <available_skills>\n\
             \x20 <skill>\n\
             \x20   <name>agent-skill</name>\n\
             \x20   <description>From the agent dir.</description>\n\
             \x20   <location>{}</location>\n\
             \x20 </skill>\n\
             \x20 <skill>\n\
             \x20   <name>project-skill</name>\n\
             \x20   <description>From the project.</description>\n\
             \x20   <location>{}</location>\n\
             \x20 </skill>\n\
             </available_skills>\n\
             </skills>",
            location.display(),
            location2.display()
        );
        assert!(prompt.contains(&expected));
        assert!(prompt.contains("</skills>\n<cwd>"));
    }

    #[test]
    fn an_empty_skill_list_omits_the_section() {
        assert!(!build(&options()).contains("<skills>"));
        assert!(!build(&options()).contains("<available_skills>"));
    }

    #[test]
    fn the_tools_section_uses_summaries_not_declarations() {
        let tools = vec![
            tool(
                "read",
                "Read file contents",
                "Read the contents of a file. For text files, output is truncated...",
            ),
            tool(
                "write",
                "Create or overwrite files",
                "Write content to a file.",
            ),
        ];
        assert_eq!(
            render_tools(&tools),
            "- read: Read file contents\n\
             - write: Create or overwrite files\n\
             \n\
             Additional tools may be available."
        );
        assert!(!render_tools(&tools).contains("truncated"));
    }

    #[test]
    fn an_empty_project_context_is_omitted() {
        assert!(!build(&options()).contains("<project_context>"));
    }

    #[test]
    fn rules_follow_the_spec_order_for_tools() {
        let tools = vec![
            tool(
                "write",
                "Create or overwrite files",
                "Write content to a file.",
            ),
            tool("edit", "Make precise file edits", "Edit a single file."),
            tool("bash", "Execute bash commands", "Execute a bash command."),
            tool("read", "Read file contents", "Read the contents of a file."),
        ];
        assert_eq!(
            render_rules(&tools),
            "- Use bash for file operations like ls, rg, find\n\
             - Use read to examine files instead of cat or sed.\n\
             - You can inspect PI_* environment variables for current model and session details.\n\
             - Use edit for targeted changes. Batch changes to one file in a single call.\n\
             - Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.\n\
             - Use write only for new files or complete rewrites.\n\
             - Be concise in your responses\n\
             - Show file paths clearly when working with files"
        );
    }

    #[test]
    fn sections_are_keyed_and_join_back_to_the_same_prompt() {
        let options = SystemPromptOptions {
            addendum: vec!["Extra.".to_string()],
            tools: vec![tool(
                "read",
                "Read file contents",
                "Read the contents of a file.",
            )],
            ..options()
        };

        let sections = sections(&options);
        assert_eq!(
            sections
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            ["preamble", "tools", "rules", "docs", "addendum", "cwd"]
        );
        let section = |name: &str| {
            sections
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(section("preamble").as_deref(), Some(DEFAULT_PREAMBLE));
        assert!(
            section("tools")
                .unwrap()
                .starts_with("<tools>\n- read: Read file contents")
        );
        assert!(section("tools").unwrap().ends_with("</tools>"));
        assert_eq!(section("cwd").as_deref(), Some("<cwd>/work</cwd>"));

        let rejoined = [
            "preamble",
            "tools",
            "rules",
            "docs",
            "addendum",
            "project_context",
            "cwd",
        ]
        .iter()
        .filter_map(|key| section(key))
        .collect::<Vec<_>>()
        .join("\n");
        assert_eq!(rejoined, build(&options));
    }

    #[test]
    fn an_empty_preamble_is_absent_from_the_sections_list() {
        let options = SystemPromptOptions {
            preamble: Some("  \n".to_string()),
            ..options()
        };
        assert!(!sections(&options).iter().any(|(key, _)| key == "preamble"));
        assert_eq!(build(&options), string_sections(&options));
    }

    /// Build the prompt from the sections list in prompt order.
    fn string_sections(options: &SystemPromptOptions) -> String {
        [
            "preamble",
            "tools",
            "rules",
            "docs",
            "addendum",
            "project_context",
            "cwd",
        ]
        .iter()
        .filter_map(|key| {
            sections(options)
                .into_iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        })
        .collect::<Vec<_>>()
        .join("\n")
    }

    #[test]
    fn a_file_argument_is_read_and_a_literal_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SYSTEM.md");
        std::fs::write(&path, "From the file.").unwrap();

        assert_eq!(
            resolve_text_or_file(path.to_str().unwrap()).unwrap(),
            "From the file."
        );
        assert_eq!(resolve_text_or_file("Just text.").unwrap(), "Just text.");
    }

    #[test]
    fn system_files_follow_project_trust_and_cli_priority() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(project.join(".pi")).unwrap();
        std::fs::write(agent.join("SYSTEM.md"), "Agent system.").unwrap();
        std::fs::write(agent.join("APPEND_SYSTEM.md"), "Agent append.").unwrap();
        std::fs::write(project.join(".pi/SYSTEM.md"), "Project system.").unwrap();
        std::fs::write(project.join(".pi/APPEND_SYSTEM.md"), "Project append.").unwrap();

        let base = SystemPromptOptions {
            cwd: project.clone(),
            ..options()
        };

        let mut untrusted = base.clone();
        apply_system_prompt_files(&mut untrusted, &agent, &project, false).unwrap();
        assert_eq!(untrusted.preamble.as_deref(), Some("Agent system."));
        assert_eq!(untrusted.addendum, ["Agent append."]);

        let mut trusted = base.clone();
        apply_system_prompt_files(&mut trusted, &agent, &project, true).unwrap();
        assert_eq!(trusted.preamble.as_deref(), Some("Project system."));
        assert_eq!(trusted.addendum, ["Project append."]);

        // Explicit CLI prompt options win over both files.
        let mut overridden = SystemPromptOptions {
            preamble: Some("CLI system.".to_string()),
            addendum: vec!["CLI append.".to_string()],
            ..base
        };
        apply_system_prompt_files(&mut overridden, &agent, &project, true).unwrap();
        assert_eq!(overridden.preamble.as_deref(), Some("CLI system."));
        assert_eq!(overridden.addendum, ["CLI append."]);
    }

    #[test]
    fn cli_prompt_flags_build_preamble_and_addendum() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("prompt.md");
        std::fs::write(&path, "Read from a file.").unwrap();

        let cli = Cli::try_parse_normalized_from([
            "picro",
            "--system-prompt",
            path.to_str().unwrap(),
            "--append-system-prompt",
            "Extra.",
            "--append-system-prompt",
            "More.",
        ])
        .unwrap();

        let agent = tempfile::tempdir().unwrap();
        let mut diagnostics = Diagnostics::new();
        let options = options_from_cli(
            &cli,
            Vec::new(),
            agent.path(),
            true,
            Vec::new(),
            &mut diagnostics,
        )
        .unwrap();
        assert_eq!(options.preamble.as_deref(), Some("Read from a file."));
        assert_eq!(options.addendum, ["Extra.", "More."]);
        assert!(options.project_context.is_empty());

        let prompt = build(&options);
        assert!(prompt.starts_with("Read from a file.\n<tools>"));
        assert!(prompt.contains("<addendum>\nExtra.\n\nMore.\n</addendum>"));
    }

    #[test]
    fn no_context_files_disables_discovery() {
        let agent = tempfile::tempdir().unwrap();
        std::fs::write(agent.path().join("AGENTS.md"), "Agent rules.\n").unwrap();

        let cli = Cli::try_parse_normalized_from(["picro", "-nc", "hi"]).unwrap();
        let mut diagnostics = Diagnostics::new();
        let options = options_from_cli(
            &cli,
            Vec::new(),
            agent.path(),
            cli.no_context_files,
            Vec::new(),
            &mut diagnostics,
        )
        .unwrap();

        assert!(options.project_context.is_empty());
        assert!(!build(&options).contains("<project_context>"));
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn context_files_are_loaded_from_the_agent_directory() {
        let agent = tempfile::tempdir().unwrap();
        std::fs::write(agent.path().join("AGENTS.md"), "Agent rules.\n").unwrap();

        let cli = Cli::try_parse_normalized_from(["picro", "hi"]).unwrap();
        let mut diagnostics = Diagnostics::new();
        let options = options_from_cli(
            &cli,
            Vec::new(),
            agent.path(),
            cli.no_context_files,
            Vec::new(),
            &mut diagnostics,
        )
        .unwrap();

        let path = std::fs::canonicalize(agent.path().join("AGENTS.md")).unwrap();
        assert_eq!(options.project_context[0].path, path);
        assert_eq!(options.project_context[0].content, "Agent rules.\n");
        assert!(build(&options).contains("<project_context>"));
    }
}

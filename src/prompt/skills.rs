//! Skill discovery, validation, rendering, and `/skill` expansion
//! (spec section 9.7).
//!
//! Discovery walks the configured locations in priority order; the first skill
//! with a given name wins. Directory sources are searched recursively for
//! `SKILL.md` and a directory that contains one is treated as a skill root, so
//! nested skill files below it are ignored. Hidden directories and
//! `node_modules` are never searched. Explicit `--skill`/`settings.skills`
//! paths may be a directory or a single `.md` file.
//!
//! Files reachable through more than one path (for example a symlink) are
//! deduplicated by canonical path without a warning. Invalid individual skills
//! produce one warning and are skipped; they never abort startup. picro only
//! reads skill text: scripts inside a skill are executed by the model through
//! the `bash` tool, never by this module.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::config::Diagnostics;
use crate::error::AppError;

/// Longest accepted skill name (spec section 9.7).
pub const MAX_NAME_LENGTH: usize = 64;

/// Longest accepted skill description (spec section 9.7).
pub const MAX_DESCRIPTION_LENGTH: usize = 1024;

/// The three lines that introduce the `<skills>` section (spec section 9.7).
pub const HEADER: [&str; 3] = [
    "The following skills provide specialized instructions for specific tasks.",
    "Use the read tool to load a skill's file when the task matches its description.",
    "Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.",
];

/// One skill discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Validated command/display name.
    pub name: String,
    /// Frontmatter description, exactly as authored.
    pub description: String,
    /// Canonical absolute path to the `SKILL.md` file.
    pub location: PathBuf,
    /// `disable-model-invocation: true` hides the skill from `<skills>` but
    /// keeps `/skill:<name>` working.
    pub disable_model_invocation: bool,
}

/// Discover skills from every configured location, highest priority first.
///
/// A skill whose name was already taken by an earlier source is skipped with a
/// warning. `enabled == false` (`--no-skills`) disables discovery and the
/// configured paths entirely. `project_trusted == false` skips project
/// `.pi/skills` and project/ancestor `.agents/skills`; agent and user-level
/// resources still load.
pub fn load(
    agent_dir: &Path,
    cwd: &Path,
    cli_paths: &[String],
    settings_paths: &[String],
    project_trusted: bool,
    enabled: bool,
    diagnostics: &mut Diagnostics,
) -> Vec<Skill> {
    let home = dirs::home_dir();
    load_with_home(
        agent_dir,
        cwd,
        home.as_deref(),
        cli_paths,
        settings_paths,
        project_trusted,
        enabled,
        diagnostics,
    )
}

/// Testable form of [`load`] with an explicit home directory.
#[allow(clippy::too_many_arguments)]
pub fn load_with_home(
    agent_dir: &Path,
    cwd: &Path,
    home: Option<&Path>,
    cli_paths: &[String],
    settings_paths: &[String],
    project_trusted: bool,
    enabled: bool,
    diagnostics: &mut Diagnostics,
) -> Vec<Skill> {
    if !enabled {
        return Vec::new();
    }

    let mut files = Vec::new();

    // 1: the agent directory is a user/global resource, never gated.
    collect_directory(&agent_dir.join("skills"), &mut files, diagnostics);

    // 2: the project's `.pi/skills`, only when the project is trusted.
    if project_trusted {
        collect_directory(&cwd.join(".pi").join("skills"), &mut files, diagnostics);
    }

    // 3: user-level `.agents/skills`, always trusted.
    if let Some(home) = home {
        collect_directory(
            &home.join(".agents").join("skills"),
            &mut files,
            diagnostics,
        );
    }

    // 4-5: `.agents/skills` from the project up to the repository root, only
    // when the project is trusted.
    if project_trusted {
        for dir in ancestor_agents_skill_dirs(cwd) {
            collect_directory(&dir, &mut files, diagnostics);
        }
    }

    // 6-7: explicit paths from `--skill` and `settings.skills`. CLI paths are
    // always explicit; project settings paths only exist when trusted.
    for raw in cli_paths.iter().chain(settings_paths.iter()) {
        collect_explicit(cwd, raw, &mut files, diagnostics);
    }

    dedupe_and_parse(files, diagnostics)
}

/// Render the `<skills>` section body (spec section 9.7).
///
/// Skills with `disable_model_invocation` are omitted. An empty string means
/// the whole section is omitted from the prompt.
pub fn render(skills: &[Skill]) -> String {
    let visible = skills
        .iter()
        .filter(|skill| !skill.disable_model_invocation)
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return String::new();
    }

    let mut lines = HEADER.map(str::to_string).to_vec();
    lines.push(String::new());
    lines.push("<available_skills>".to_string());
    for skill in visible {
        lines.push("  <skill>".to_string());
        lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
        lines.push(format!(
            "    <description>{}</description>",
            escape_xml(&skill.description)
        ));
        lines.push(format!(
            "    <location>{}</location>",
            escape_xml(&skill.location.display().to_string())
        ));
        lines.push("  </skill>".to_string());
    }
    lines.push("</available_skills>".to_string());
    lines.join("\n")
}

/// Dynamic `/skill:<name>` commands, for command completion.
pub fn command_candidates(skills: &[Skill]) -> Vec<super::DynamicCommand> {
    skills
        .iter()
        .map(|skill| super::DynamicCommand {
            name: format!("skill:{}", skill.name),
            description: one_line(&skill.description),
        })
        .collect()
}

/// Read a skill's `SKILL.md` as the `/skill:<name> [args]` user message.
///
/// Non-empty arguments follow the file text after a blank line. Scripts are
/// never executed; the whole file is returned as text.
pub fn expand(skill: &Skill, args: &str) -> Result<String, AppError> {
    let content = fs::read_to_string(&skill.location).map_err(|err| {
        AppError::runtime(format!(
            "cannot read skill file {}: {err}",
            skill.location.display()
        ))
    })?;
    let body = content.trim_end();
    let args = args.trim();
    if args.is_empty() {
        Ok(body.to_string())
    } else {
        Ok(format!("{body}\n\n{args}"))
    }
}

/// First non-empty line of a description, for the one-line completion row.
fn one_line(description: &str) -> String {
    description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The repository root: the nearest directory containing a `.git` entry.
fn repo_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// `.agents/skills` from the project up to the repository root.
///
/// Without a repository root only the project directory itself is inspected, so
/// unrelated filesystem ancestors are never scanned.
fn ancestor_agents_skill_dirs(cwd: &Path) -> Vec<PathBuf> {
    let root = repo_root(cwd);
    let mut dirs = Vec::new();
    for dir in cwd.ancestors() {
        dirs.push(dir.join(".agents").join("skills"));
        match root.as_deref() {
            Some(root) if dir == root => break,
            Some(_) => {}
            None => break,
        }
    }
    dirs
}

/// Collect `SKILL.md` files from a directory tree.
fn collect_directory(dir: &Path, files: &mut Vec<PathBuf>, diagnostics: &mut Diagnostics) {
    if !dir.is_dir() {
        return;
    }

    // A directory that contains `SKILL.md` is itself a skill root; do not look
    // at `.md` files beside it or recurse below it.
    let root_skill = dir.join("SKILL.md");
    if root_skill.is_file() {
        files.push(root_skill);
        return;
    }

    let mut walker = WalkDir::new(dir)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter();

    while let Some(entry) = walker.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                diagnostics.warn_once(format!("cannot search for skills: {err}"));
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }

        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_dir() {
            if name.starts_with('.') || name == "node_modules" {
                walker.skip_current_dir();
                continue;
            }
            let nested_skill = entry.path().join("SKILL.md");
            if nested_skill.is_file() {
                files.push(nested_skill);
                walker.skip_current_dir();
            }
            continue;
        }

        if entry.file_type().is_file() && name == "SKILL.md" {
            files.push(entry.path().to_path_buf());
        }
    }
}

/// Collect one explicit `--skill`/`settings.skills` path.
fn collect_explicit(
    cwd: &Path,
    raw: &str,
    files: &mut Vec<PathBuf>,
    diagnostics: &mut Diagnostics,
) {
    let path = resolve_path(cwd, raw);
    match fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => collect_directory(&path, files, diagnostics),
        Ok(meta) if meta.is_file() && path.extension().is_some_and(|ext| ext == "md") => {
            files.push(path)
        }
        Ok(_) => diagnostics.warn_once(format!(
            "skill path {} is not a directory or markdown file; skipping",
            path.display()
        )),
        Err(err) => diagnostics.warn_once(format!(
            "cannot read skill path {}: {err}; skipping",
            path.display()
        )),
    }
}

fn resolve_path(cwd: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw.trim());
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// Deduplicate by canonical path, then parse and resolve name conflicts in
/// discovery order.
fn dedupe_and_parse(files: Vec<PathBuf>, diagnostics: &mut Diagnostics) -> Vec<Skill> {
    let mut seen_paths = HashSet::new();
    let mut names: HashMap<String, PathBuf> = HashMap::new();
    let mut skills = Vec::new();

    for path in files {
        let real = fs::canonicalize(&path).unwrap_or(path);
        if !seen_paths.insert(real.clone()) {
            continue;
        }

        let Some(skill) = parse_skill(&real, diagnostics) else {
            continue;
        };

        if let Some(existing) = names.get(&skill.name) {
            diagnostics.warn_once(format!(
                "skill name '{}' from {} conflicts with {}; skipping the later skill",
                skill.name,
                skill.location.display(),
                existing.display()
            ));
            continue;
        }

        names.insert(skill.name.clone(), skill.location.clone());
        skills.push(skill);
    }

    skills
}

#[derive(Debug, Default, Deserialize)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(rename = "disable-model-invocation")]
    disable_model_invocation: Option<bool>,
}

/// Parse and validate one skill file.
fn parse_skill(path: &Path, diagnostics: &mut Diagnostics) -> Option<Skill> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) => {
            diagnostics.warn_once(format!(
                "cannot read skill file {}: {err}; skipping",
                path.display()
            ));
            return None;
        }
    };

    let frontmatter = match parse_frontmatter(&content) {
        Ok(frontmatter) => frontmatter,
        Err(err) => {
            diagnostics.warn_once(format!(
                "cannot parse skill frontmatter in {}: {err}; skipping",
                path.display()
            ));
            return None;
        }
    };

    let description = frontmatter.description.unwrap_or_default();
    if description.trim().is_empty() {
        diagnostics.warn_once(format!(
            "skill {} has no description; skipping",
            path.display()
        ));
        return None;
    }
    if description.chars().count() > MAX_DESCRIPTION_LENGTH {
        diagnostics.warn_once(format!(
            "skill {} has a description longer than {MAX_DESCRIPTION_LENGTH} characters; loading anyway",
            path.display()
        ));
    }

    let name = frontmatter
        .name
        .filter(|name| !name.is_empty())
        .or_else(|| {
            path.parent()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    if !valid_name(&name) {
        diagnostics.warn_once(format!(
            "skill {} has an invalid name '{name}'; expected lowercase letters, digits, and single hyphens (max {MAX_NAME_LENGTH} characters); loading anyway",
            path.display()
        ));
    }

    Some(Skill {
        name,
        description,
        location: path.to_path_buf(),
        disable_model_invocation: frontmatter.disable_model_invocation.unwrap_or(false),
    })
}

/// `[a-z0-9]+(-[a-z0-9]+)*`, at most [`MAX_NAME_LENGTH`] bytes.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LENGTH
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

/// Extract and parse YAML frontmatter delimited by `---` lines.
fn parse_frontmatter(content: &str) -> Result<RawFrontmatter, AppError> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    if !normalized.starts_with("---") {
        return Ok(RawFrontmatter::default());
    }
    let Some(end) = normalized[3..].find("\n---").map(|index| index + 3) else {
        return Ok(RawFrontmatter::default());
    };

    // `get` keeps an oddly shaped opening delimiter from panicking on a
    // non-char boundary.
    let yaml = normalized.get(4..end).unwrap_or("");
    if yaml.trim().is_empty() {
        return Ok(RawFrontmatter::default());
    }

    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml)
        .map_err(|err| AppError::runtime(format!("invalid YAML: {err}")))?;
    if !value.is_mapping() {
        return Ok(RawFrontmatter::default());
    }
    serde_yaml_ng::from_value(value)
        .map_err(|err| AppError::runtime(format!("invalid frontmatter: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn skill_file(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n\nBody.\n")
    }

    fn names(skills: &[Skill]) -> Vec<&str> {
        skills.iter().map(|skill| skill.name.as_str()).collect()
    }

    fn load_tree(
        agent: &Path,
        cwd: &Path,
        home: Option<&Path>,
        cli: &[&str],
        settings: &[&str],
    ) -> (Vec<Skill>, Vec<String>) {
        let cli = cli
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        let settings = settings
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        let mut diagnostics = Diagnostics::new();
        let skills = load_with_home(
            agent,
            cwd,
            home,
            &cli,
            &settings,
            true,
            true,
            &mut diagnostics,
        );
        (skills, diagnostics.messages().to_vec())
    }

    #[test]
    fn discovery_follows_the_spec_priority_order() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        let cwd = repo.join("pkg");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        write(
            &agent.join("skills/agent-skill/SKILL.md"),
            &skill_file("agent-skill", "from the agent dir"),
        );
        write(
            &cwd.join(".pi/skills/pi-skill/SKILL.md"),
            &skill_file("pi-skill", "from .pi"),
        );
        write(
            &home.join(".agents/skills/home-skill/SKILL.md"),
            &skill_file("home-skill", "from home"),
        );
        write(
            &cwd.join(".agents/skills/leaf-skill/SKILL.md"),
            &skill_file("leaf-skill", "from the project"),
        );
        write(
            &repo.join(".agents/skills/root-skill/SKILL.md"),
            &skill_file("root-skill", "from the repo root"),
        );
        write(
            &temp.path().join("cli/skill/SKILL.md"),
            &skill_file("cli-skill", "from a flag"),
        );
        write(
            &temp.path().join("settings/skill/SKILL.md"),
            &skill_file("settings-skill", "from settings"),
        );
        // Above the repository root: never scanned.
        write(
            &temp.path().join(".agents/skills/outside-skill/SKILL.md"),
            &skill_file("outside-skill", "outside the repo"),
        );

        let (skills, warnings) = load_tree(
            &agent,
            &cwd,
            Some(&home),
            &[temp.path().join("cli").to_str().unwrap()],
            &[temp.path().join("settings").to_str().unwrap()],
        );

        assert_eq!(
            names(&skills),
            [
                "agent-skill",
                "pi-skill",
                "home-skill",
                "leaf-skill",
                "root-skill",
                "cli-skill",
                "settings-skill",
            ]
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn untrusted_projects_keep_user_skills_but_skip_project_skills() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let home = temp.path().join("home");
        let project = temp.path().join("project");
        fs::create_dir_all(project.join(".git")).unwrap();
        write(
            &agent.join("skills/agent-skill/SKILL.md"),
            &skill_file("agent-skill", "from the agent dir"),
        );
        write(
            &project.join(".pi/skills/project-skill/SKILL.md"),
            &skill_file("project-skill", "from the project"),
        );
        write(
            &home.join(".agents/skills/home-skill/SKILL.md"),
            &skill_file("home-skill", "from home"),
        );
        write(
            &project.join(".agents/skills/ancestor-skill/SKILL.md"),
            &skill_file("ancestor-skill", "from an ancestor"),
        );

        let mut diagnostics = Diagnostics::new();
        let untrusted = load_with_home(
            &agent,
            &project,
            Some(&home),
            &[],
            &[],
            false,
            true,
            &mut diagnostics,
        );
        assert_eq!(names(&untrusted), ["agent-skill", "home-skill"]);

        let trusted = load_with_home(
            &agent,
            &project,
            Some(&home),
            &[],
            &[],
            true,
            true,
            &mut diagnostics,
        );
        assert_eq!(
            names(&trusted),
            [
                "agent-skill",
                "project-skill",
                "home-skill",
                "ancestor-skill"
            ]
        );
    }

    #[test]
    fn a_later_duplicate_name_is_skipped_with_one_warning() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        write(
            &agent.join("skills/shared/SKILL.md"),
            &skill_file("shared", "the winner"),
        );
        write(
            &project.join(".pi/skills/other/SKILL.md"),
            &skill_file("shared", "the loser"),
        );

        let (skills, warnings) = load_tree(&agent, &project, None, &[], &[]);

        assert_eq!(names(&skills), ["shared"]);
        assert_eq!(skills[0].description, "the winner");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("skill name 'shared'"));
        assert!(warnings[0].contains("conflicts"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_duplicate_is_silently_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        fs::create_dir_all(&agent).unwrap();
        write(
            &agent.join("skills/real/SKILL.md"),
            &skill_file("real", "the only copy"),
        );
        fs::create_dir_all(project.join(".pi/skills")).unwrap();
        std::os::unix::fs::symlink(agent.join("skills/real"), project.join(".pi/skills/link"))
            .unwrap();

        let (skills, warnings) = load_tree(&agent, &project, None, &[], &[]);

        assert_eq!(names(&skills), ["real"]);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn an_invalid_name_still_loads_with_a_warning() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let project = temp.path().join("project");
        write(
            &agent.join("skills/bad/SKILL.md"),
            &skill_file("Not Valid", "still usable"),
        );

        let (skills, warnings) = load_tree(&agent, &project, None, &[], &[]);

        assert_eq!(names(&skills), ["Not Valid"]);
        assert_eq!(skills[0].description, "still usable");
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("invalid name"));
    }

    #[test]
    fn a_name_longer_than_the_limit_is_invalid_but_loads() {
        let temp = tempfile::tempdir().unwrap();
        let long = "a".repeat(MAX_NAME_LENGTH + 1);
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/long/SKILL.md"),
            &skill_file(&long, "long name"),
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(skills.len(), 1);
        assert!(warnings[0].contains("invalid name"));
    }

    #[test]
    fn a_missing_description_skips_the_skill_with_one_warning() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/empty/SKILL.md"),
            "---\nname: empty\n---\n\nBody.\n",
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert!(skills.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("no description"));
    }

    #[test]
    fn an_empty_description_skips_the_skill() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/blank/SKILL.md"),
            "---\nname: blank\ndescription: \"  \"\n---\n",
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert!(skills.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("no description"));
    }

    #[test]
    fn invalid_yaml_warns_and_skips_only_that_skill() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/broken/SKILL.md"),
            "---\nname: [unclosed\n---\n",
        );
        write(
            &agent.join("skills/fine/SKILL.md"),
            &skill_file("fine", "still loads"),
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["fine"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("frontmatter"));
    }

    #[test]
    fn an_over_long_description_warns_but_still_loads() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let description = "d".repeat(MAX_DESCRIPTION_LENGTH + 1);
        write(
            &agent.join("skills/long/SKILL.md"),
            &skill_file("long", &description),
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["long"]);
        assert!(warnings[0].contains("longer than"));
    }

    #[test]
    fn the_name_falls_back_to_the_parent_directory() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/directory-name/SKILL.md"),
            "---\ndescription: no name in frontmatter\n---\n",
        );

        let (skills, warnings) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["directory-name"]);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn directories_are_searched_recursively_for_skill_md() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/group/nested/deep/SKILL.md"),
            &skill_file("deep", "found recursively"),
        );

        let (skills, _) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["deep"]);
    }

    #[test]
    fn a_skill_root_is_not_searched_further_for_nested_skills() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/outer/SKILL.md"),
            &skill_file("outer", "the root skill"),
        );
        write(
            &agent.join("skills/outer/inner/SKILL.md"),
            &skill_file("inner", "below the root"),
        );

        let (skills, _) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["outer"]);
    }

    #[test]
    fn hidden_directories_node_modules_and_root_markdown_are_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/.hidden/SKILL.md"),
            &skill_file("hidden", "hidden"),
        );
        write(
            &agent.join("skills/node_modules/pkg/SKILL.md"),
            &skill_file("vendored", "vendored"),
        );
        write(
            &agent.join("skills/loose/SKILL.md"),
            &skill_file("loose", "loose"),
        );
        write(
            &agent.join("skills/README.md"),
            "---\nname: readme\ndescription: not a skill\n---\n",
        );

        let (skills, _) = load_tree(&agent, temp.path(), None, &[], &[]);

        assert_eq!(names(&skills), ["loose"]);
    }

    #[test]
    fn explicit_files_must_end_with_markdown_but_may_be_nested() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let explicit = temp.path().join("nested/skill.md");
        write(
            &explicit,
            "---\nname: nested\ndescription: explicit file\n---\n",
        );
        let other = temp.path().join("not-markdown.txt");
        write(&other, "ignore me");

        let (skills, warnings) = load_tree(
            &agent,
            temp.path(),
            None,
            &[explicit.to_str().unwrap(), other.to_str().unwrap()],
            &[],
        );

        assert_eq!(names(&skills), ["nested"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("not a directory or markdown file"));
    }

    #[test]
    fn explicit_paths_are_resolved_against_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &temp.path().join("extra/skill/SKILL.md"),
            &skill_file("extra", "relative path"),
        );

        let (skills, _) = load_tree(&agent, temp.path(), None, &["extra"], &[]);

        assert_eq!(names(&skills), ["extra"]);
    }

    #[test]
    fn no_skills_disables_discovery_and_configured_paths() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        write(
            &agent.join("skills/some/SKILL.md"),
            &skill_file("some", "never loaded"),
        );
        write(
            &temp.path().join("extra/skill/SKILL.md"),
            &skill_file("extra", "never loaded"),
        );

        let mut diagnostics = Diagnostics::new();
        let skills = load_with_home(
            &agent,
            temp.path(),
            None,
            &["extra".to_string()],
            &["extra".to_string()],
            true,
            false,
            &mut diagnostics,
        );

        assert!(skills.is_empty());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn render_matches_the_spec_shape_and_escapes_xml() {
        let skills = vec![
            Skill {
                name: "alpha".to_string(),
                description: "Use <this> & that's \"quoted\"".to_string(),
                location: PathBuf::from("/skills/alpha/SKILL.md"),
                disable_model_invocation: false,
            },
            Skill {
                name: "hidden".to_string(),
                description: "not in the prompt".to_string(),
                location: PathBuf::from("/skills/hidden/SKILL.md"),
                disable_model_invocation: true,
            },
        ];

        assert_eq!(
            render(&skills),
            "The following skills provide specialized instructions for specific tasks.\n\
             Use the read tool to load a skill's file when the task matches its description.\n\
             Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.\n\
             \n\
             <available_skills>\n\
             \x20 <skill>\n\
             \x20   <name>alpha</name>\n\
             \x20   <description>Use &lt;this&gt; &amp; that&apos;s &quot;quoted&quot;</description>\n\
             \x20   <location>/skills/alpha/SKILL.md</location>\n\
             \x20 </skill>\n\
             </available_skills>"
        );
        assert!(!render(&skills).contains("hidden"));
    }

    #[test]
    fn render_is_empty_when_every_skill_is_hidden() {
        let skills = vec![Skill {
            name: "hidden".to_string(),
            description: "not in the prompt".to_string(),
            location: PathBuf::from("/skills/hidden/SKILL.md"),
            disable_model_invocation: true,
        }];

        assert_eq!(render(&skills), "");
        assert_eq!(render(&[]), "");
    }

    #[test]
    fn command_candidates_use_skill_names_and_one_line_descriptions() {
        let skills = vec![Skill {
            name: "code-review".to_string(),
            description: "Review the changes.\nSecond line is ignored.".to_string(),
            location: PathBuf::from("/skills/code-review/SKILL.md"),
            disable_model_invocation: true,
        }];

        let candidates = command_candidates(&skills);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].name, "skill:code-review");
        assert_eq!(candidates[0].description, "Review the changes.");
    }

    #[test]
    fn expand_reads_the_file_and_appends_arguments() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SKILL.md");
        write(
            &path,
            "---\nname: demo\ndescription: demo\n---\n\nDo the thing.\n",
        );
        let skill = Skill {
            name: "demo".to_string(),
            description: "demo".to_string(),
            location: path.clone(),
            disable_model_invocation: false,
        };

        let text = expand(&skill, "").unwrap();
        assert!(text.contains("Do the thing."));
        assert!(!text.ends_with('\n'));

        let text = expand(&skill, "  extra args  ").unwrap();
        assert!(text.ends_with("Do the thing.\n\nextra args"));
    }

    #[test]
    fn expand_reports_a_missing_file() {
        let skill = Skill {
            name: "missing".to_string(),
            description: "gone".to_string(),
            location: PathBuf::from("/nowhere/SKILL.md"),
            disable_model_invocation: false,
        };

        let err = expand(&skill, "").unwrap_err();
        assert!(err.to_string().contains("cannot read skill file"));
    }

    #[test]
    fn repository_boundaries_limit_the_ancestor_search() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let cwd = repo.join("pkg/nested");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&cwd).unwrap();

        let dirs = ancestor_agents_skill_dirs(&cwd);
        assert_eq!(
            dirs,
            [
                cwd.join(".agents/skills"),
                repo.join("pkg/.agents/skills"),
                repo.join(".agents/skills"),
            ]
        );

        let outside = temp.path().join("plain/nested");
        fs::create_dir_all(&outside).unwrap();
        assert_eq!(
            ancestor_agents_skill_dirs(&outside),
            [outside.join(".agents/skills")]
        );
    }

    #[test]
    fn valid_names_follow_the_agent_skills_pattern() {
        for name in ["a", "alpha", "a1", "code-review", "a-b-c", &"a".repeat(64)] {
            assert!(valid_name(name), "{name} should be valid");
        }
        for name in [
            "",
            "Alpha",
            "a_b",
            "a--b",
            "-a",
            "a-",
            "a.b",
            &"a".repeat(65),
        ] {
            assert!(!valid_name(name), "{name:?} should be invalid");
        }
    }
}

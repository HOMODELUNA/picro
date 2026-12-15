//! Prompt template discovery, argument parsing, substitution, and expansion
//! (spec section 9.8).
//!
//! Discovery follows pi 1.10.0: `<agent-dir>/prompts/`, `<project>/.pi/prompts/`,
//! then explicit `--prompt-template` paths and finally `settings.prompts`.
//! Directory sources contribute only their direct `.md` children; an explicit
//! path may point at a nested file or at a directory with the same rule. The
//! first template with a given name wins and later duplicates are skipped with
//! a warning. A template that cannot be read or parsed is skipped with a
//! warning; it never aborts startup.
//!
//! [`parse_command_args`] and [`substitute_args`] are quirk-for-quirk ports of
//! pi's `parseCommandArgs` and `substituteArgs`. Replacement works on the
//! template text only, so patterns inside arguments or default values are never
//! substituted again.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::Diagnostics;
use crate::prompt::DynamicCommand;

/// Length after which the body-derived description is truncated (spec 9.8).
pub const DESCRIPTION_FALLBACK_CHARS: usize = 60;

/// Suffix appended when the body-derived description is truncated.
pub const DESCRIPTION_ELLIPSIS: &str = "...";

/// One prompt template discovered on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplate {
    /// Command name, without the leading `/`: the file name minus `.md`.
    pub name: String,
    /// Frontmatter `description`, or the first non-empty body line.
    pub description: String,
    /// Frontmatter `argument-hint`, when present and non-empty.
    pub argument_hint: Option<String>,
    /// Template body, without the frontmatter block.
    pub content: String,
    /// Canonical absolute path to the source file.
    pub path: PathBuf,
}

/// Discover prompt templates from every configured location.
///
/// `enabled == false` (`--no-prompt-templates`) disables discovery *and* the
/// configured paths, matching `--no-skills`. `project_trusted == false` skips
/// the project's `.pi/prompts`; agent and explicit resources still load.
pub fn load(
    agent_dir: &Path,
    cwd: &Path,
    cli_paths: &[String],
    settings_paths: &[String],
    project_trusted: bool,
    enabled: bool,
    diagnostics: &mut Diagnostics,
) -> Vec<PromptTemplate> {
    if !enabled {
        return Vec::new();
    }

    let mut files = Vec::new();

    // 1: the agent directory is a user/global resource, never gated.
    collect_directory(&agent_dir.join("prompts"), &mut files, diagnostics);

    // 2: the project's `.pi/prompts`, only when the project is trusted.
    if project_trusted {
        collect_directory(&cwd.join(".pi").join("prompts"), &mut files, diagnostics);
    }

    // 3-4: explicit paths from `--prompt-template` and `settings.prompts`.
    for raw in cli_paths.iter().chain(settings_paths.iter()) {
        collect_explicit(cwd, raw, &mut files, diagnostics);
    }

    dedupe_and_parse(files, diagnostics)
}

/// Dynamic `/<name>` commands, for command completion.
pub fn command_candidates(templates: &[PromptTemplate]) -> Vec<DynamicCommand> {
    templates
        .iter()
        .map(|template| DynamicCommand {
            name: template.name.clone(),
            description: one_line(&template.description),
        })
        .collect()
}

/// Expand `/<name> [args]` when `name` is a loaded template.
///
/// Mirrors pi's `expandPromptTemplate`: the text must start with `/`, the name
/// runs to the first whitespace, and the remaining text (after any leading
/// whitespace) is the argument string. `None` means "leave the text alone", so
/// callers keep their existing unknown-command behavior.
pub fn expand(text: &str, templates: &[PromptTemplate]) -> Option<String> {
    let rest = text.strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(0) => return None,
        Some(index) => (
            &rest[..index],
            rest[index..].trim_start_matches(char::is_whitespace),
        ),
        None => (rest, ""),
    };
    if name.is_empty() {
        return None;
    }

    let template = templates.iter().find(|template| template.name == name)?;
    let args = parse_command_args(args);
    Some(substitute_args(&template.content, &args))
}

/// Split an argument string using pi's bash-style quoting rules.
///
/// Whitespace splits tokens outside quotes. A quote opens a token only at its
/// start; inside a double-quoted token `\"` yields `"`, and inside a
/// single-quoted token `\'` yields `'`. Empty quoted arguments are preserved.
/// An unclosed quote is re-read literally from the quote character, after which
/// parsing continues normally.
pub fn parse_command_args(input: &str) -> Vec<String> {
    let chars = input.chars().collect::<Vec<char>>();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut in_quote: Option<char> = None;
    // Where the open quote started, so an unclosed quote can be re-read as
    // literal text.
    let mut quote_start = 0;
    let mut index = 0;

    while index < chars.len() {
        let character = chars[index];
        if let Some(quote) = in_quote {
            if character == '\\' && chars.get(index + 1) == Some(&quote) {
                // A backslash before the open quote's character keeps it as
                // text: "say \"hi\"" gives `say "hi"`.
                current.push(quote);
                index += 1;
            } else if character == quote {
                in_quote = None;
            } else {
                current.push(character);
            }
        } else if (character == '"' || character == '\'') && !has_token {
            // Quotes only open at the start of an argument, so apostrophes
            // inside words stay literal.
            in_quote = Some(character);
            quote_start = index;
            has_token = true;
        } else if character.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
        } else {
            current.push(character);
            has_token = true;
        }

        // Unclosed quote: keep the quote character as text and parse the rest
        // normally. `current` was empty when the quote opened.
        if in_quote.is_some() && index == chars.len() - 1 {
            in_quote = None;
            current.clear();
            current.push(chars[quote_start]);
            index = quote_start;
        }
        index += 1;
    }

    if has_token {
        args.push(current);
    }
    args
}

/// Replace argument placeholders in a template body.
///
/// Supported forms: `$1`, `$2`, ...; `$@` and `$ARGUMENTS` for every argument
/// joined with single spaces; `${N:-default}`, `${@:-default}`, and
/// `${ARGUMENTS:-default}`; and the bash-style slices `${@:N}` and `${@:N:L}`
/// where `N` is 1-indexed and `0` clamps to `1`.
pub fn substitute_args(content: &str, args: &[String]) -> String {
    let all_args = args.join(" ");
    let mut output = String::with_capacity(content.len());
    let mut cursor = 0;

    while let Some(offset) = content[cursor..].find('$') {
        let at = cursor + offset;
        output.push_str(&content[cursor..at]);
        match placeholder(content, at, args, &all_args) {
            Some((value, end)) => {
                output.push_str(&value);
                cursor = end;
            }
            None => {
                output.push('$');
                cursor = at + 1;
            }
        }
    }
    output.push_str(&content[cursor..]);
    output
}

/// One placeholder starting at the `$` at byte offset `at`.
///
/// The alternatives are tried in the same order as pi's regex:
/// `${TARGET:-DEFAULT}`, then `${@:N[:L]}`, then `$TARGET`.
fn placeholder(
    content: &str,
    at: usize,
    args: &[String],
    all_args: &str,
) -> Option<(String, usize)> {
    if let Some((target, target_end)) = prefixed_target(content, at) {
        if content[target_end..].starts_with(":-") {
            let default_start = target_end + 2;
            if let Some(close) = content[default_start..].find('}') {
                let default = &content[default_start..default_start + close];
                let value = match target {
                    Target::All => (!all_args.is_empty()).then_some(all_args),
                    Target::Index(index) => args
                        .get(index.wrapping_sub(1))
                        .map(String::as_str)
                        .filter(|value| !value.is_empty()),
                };
                return Some((
                    value.unwrap_or(default).to_string(),
                    default_start + close + 1,
                ));
            }
        }
    }

    if content[at..].starts_with("${@:") {
        if let Some((start, start_end)) = digits(content, at + 4) {
            let mut end = start_end;
            let mut length = None;
            if content[end..].starts_with(':') {
                if let Some((value, value_end)) = digits(content, end + 1) {
                    length = Some(value);
                    end = value_end;
                }
            }
            if content[end..].starts_with('}') {
                let first = start.saturating_sub(1) as usize;
                let selected = match length {
                    Some(length) => args
                        .iter()
                        .skip(first)
                        .take(length as usize)
                        .cloned()
                        .collect::<Vec<_>>(),
                    None => args.iter().skip(first).cloned().collect::<Vec<_>>(),
                };
                return Some((selected.join(" "), end + 1));
            }
        }
    }

    if content[at..].starts_with("$ARGUMENTS") {
        return Some((all_args.to_string(), at + "$ARGUMENTS".len()));
    }
    if content[at..].starts_with("$@") {
        return Some((all_args.to_string(), at + 2));
    }
    let (index, end) = digits(content, at + 1)?;
    Some((
        args.get(index.wrapping_sub(1) as usize)
            .cloned()
            .unwrap_or_default(),
        end,
    ))
}

/// The target of a `${...:-...}` placeholder, starting right after `${`.
fn prefixed_target(content: &str, at: usize) -> Option<(Target, usize)> {
    let rest = content.get(at + 2..)?;
    if !content[at..].starts_with("${") {
        return None;
    }
    if rest.starts_with("ARGUMENTS") {
        return Some((Target::All, at + 2 + "ARGUMENTS".len()));
    }
    if rest.starts_with('@') {
        return Some((Target::All, at + 3));
    }
    let (index, end) = digits(content, at + 2)?;
    Some((Target::Index(index as usize), end))
}

enum Target {
    All,
    Index(usize),
}

/// Parse a run of ASCII digits; `None` when none are present.
///
/// Overflow saturates, so an absurdly large index simply matches no argument.
fn digits(content: &str, start: usize) -> Option<(u64, usize)> {
    let bytes = content.as_bytes();
    let mut end = start;
    let mut value: u64 = 0;
    while let Some(byte) = bytes.get(end) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value
            .saturating_mul(10)
            .saturating_add(u64::from(byte - b'0'));
        end += 1;
    }
    (end > start).then_some((value, end))
}

/// First non-empty description line, truncated to the pi fallback length.
fn fallback_description(body: &str) -> String {
    let Some(line) = body.split('\n').find(|line| !line.trim().is_empty()) else {
        return String::new();
    };
    let mut description = line
        .chars()
        .take(DESCRIPTION_FALLBACK_CHARS)
        .collect::<String>();
    if line.chars().count() > DESCRIPTION_FALLBACK_CHARS {
        description.push_str(DESCRIPTION_ELLIPSIS);
    }
    description
}

/// First non-empty line of a description, trimmed for the completion row.
fn one_line(description: &str) -> String {
    description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Collect the direct `.md` children of a directory, sorted by name.
fn collect_directory(dir: &Path, files: &mut Vec<PathBuf>, diagnostics: &mut Diagnostics) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return,
        Err(err) => {
            diagnostics.warn_once(format!(
                "cannot read prompt template directory {}: {err}; skipping",
                dir.display()
            ));
            return;
        }
    };

    let mut paths = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().ends_with(".md") {
            continue;
        }
        let path = entry.path();
        let is_file = match entry.file_type() {
            Ok(file_type) if file_type.is_symlink() => {
                // Follow the link; a broken symlink is skipped silently.
                fs::metadata(&path).is_ok_and(|meta| meta.is_file())
            }
            Ok(file_type) => file_type.is_file(),
            Err(_) => false,
        };
        if is_file {
            paths.push(path);
        }
    }
    paths.sort();
    files.extend(paths);
}

/// Collect one explicit `--prompt-template`/`settings.prompts` path.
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
            "prompt template path {} is not a directory or markdown file; skipping",
            path.display()
        )),
        Err(err) => diagnostics.warn_once(format!(
            "cannot read prompt template path {}: {err}; skipping",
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
fn dedupe_and_parse(files: Vec<PathBuf>, diagnostics: &mut Diagnostics) -> Vec<PromptTemplate> {
    let mut seen_paths = HashSet::new();
    let mut names: HashMap<String, PathBuf> = HashMap::new();
    let mut templates = Vec::new();

    for path in files {
        let real = fs::canonicalize(&path).unwrap_or(path);
        if !seen_paths.insert(real.clone()) {
            continue;
        }

        let Some(template) = parse_template(&real, diagnostics) else {
            continue;
        };

        if let Some(existing) = names.get(&template.name) {
            diagnostics.warn_once(format!(
                "prompt template name '{}' from {} conflicts with {}; skipping the later template",
                template.name,
                template.path.display(),
                existing.display()
            ));
            continue;
        }

        names.insert(template.name.clone(), template.path.clone());
        templates.push(template);
    }

    templates
}

#[derive(Debug, Default, Deserialize)]
struct RawFrontmatter {
    description: Option<serde_yaml_ng::Value>,
    #[serde(rename = "argument-hint")]
    argument_hint: Option<serde_yaml_ng::Value>,
}

impl RawFrontmatter {
    fn description(&self) -> Option<&str> {
        self.description.as_ref().and_then(|value| value.as_str())
    }

    fn argument_hint(&self) -> Option<&str> {
        self.argument_hint.as_ref().and_then(|value| value.as_str())
    }
}

struct ParsedContent {
    frontmatter: RawFrontmatter,
    body: String,
}

/// Split YAML frontmatter from the body, matching pi's `parseFrontmatter`.
fn parse_content(content: &str) -> Result<ParsedContent, String> {
    let normalized = content
        .strip_prefix('\u{feff}')
        .unwrap_or(content)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let Some(end) = normalized
        .starts_with("---")
        .then(|| normalized[3..].find("\n---").map(|index| index + 3))
        .flatten()
    else {
        return Ok(ParsedContent {
            frontmatter: RawFrontmatter::default(),
            body: normalized,
        });
    };

    // `get` keeps an oddly shaped opening delimiter from panicking on a
    // non-char boundary.
    let yaml = normalized.get(4..end).unwrap_or("");
    let frontmatter = if yaml.trim().is_empty() {
        RawFrontmatter::default()
    } else {
        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(yaml).map_err(|err| format!("invalid YAML: {err}"))?;
        if value.is_mapping() {
            serde_yaml_ng::from_value(value).map_err(|err| format!("invalid frontmatter: {err}"))?
        } else {
            // pi reads fields off a non-mapping value without failing.
            RawFrontmatter::default()
        }
    };

    Ok(ParsedContent {
        frontmatter,
        body: normalized.get(end + 4..).unwrap_or("").trim().to_string(),
    })
}

/// Parse one prompt template file.
fn parse_template(path: &Path, diagnostics: &mut Diagnostics) -> Option<PromptTemplate> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) => {
            diagnostics.warn_once(format!(
                "cannot read prompt template {}: {err}; skipping",
                path.display()
            ));
            return None;
        }
    };

    let parsed = match parse_content(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            diagnostics.warn_once(format!(
                "cannot parse prompt template frontmatter in {}: {err}; skipping",
                path.display()
            ));
            return None;
        }
    };

    let Some(file_name) = path.file_name().map(|name| name.to_string_lossy()) else {
        diagnostics.warn_once(format!(
            "prompt template {} has no file name; skipping",
            path.display()
        ));
        return None;
    };
    let name = file_name
        .strip_suffix(".md")
        .unwrap_or(&file_name)
        .to_string();

    let description = parsed
        .frontmatter
        .description()
        .filter(|description| !description.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| fallback_description(&parsed.body));

    let argument_hint = parsed
        .frontmatter
        .argument_hint()
        .filter(|hint| !hint.is_empty())
        .map(str::to_string);

    Some(PromptTemplate {
        name,
        description,
        argument_hint,
        content: parsed.body,
        path: path.to_path_buf(),
    })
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

    fn template(name: &str, content: &str) -> PromptTemplate {
        PromptTemplate {
            name: name.to_string(),
            description: String::new(),
            argument_hint: None,
            content: content.to_string(),
            path: PathBuf::from(format!("/prompts/{name}.md")),
        }
    }

    fn find<'a>(templates: &'a [PromptTemplate], name: &str) -> &'a PromptTemplate {
        templates
            .iter()
            .find(|template| template.name == name)
            .unwrap_or_else(|| panic!("missing template {name}"))
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn load_tree(
        agent: &Path,
        cwd: &Path,
        cli: &[&str],
        settings: &[&str],
    ) -> (Vec<PromptTemplate>, Vec<String>) {
        let mut diagnostics = Diagnostics::new();
        let cli = cli
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        let settings = settings
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        let templates = load(agent, cwd, &cli, &settings, true, true, &mut diagnostics);
        (templates, diagnostics.messages().to_vec())
    }

    #[test]
    fn argument_parsing_splits_on_whitespace_outside_quotes() {
        assert_eq!(parse_command_args("a b c"), args(&["a", "b", "c"]));
        assert_eq!(parse_command_args("  a   b  "), args(&["a", "b"]));
        assert!(parse_command_args("").is_empty());
        assert!(parse_command_args("   \n\t ").is_empty());
        assert_eq!(
            parse_command_args("\"hello world\" second"),
            args(&["hello world", "second"])
        );
        assert_eq!(
            parse_command_args("'hello world' second"),
            args(&["hello world", "second"])
        );
    }

    #[test]
    fn empty_quoted_arguments_are_preserved() {
        assert_eq!(parse_command_args("\"\" ''"), args(&["", ""]));
        assert_eq!(parse_command_args("\"\""), args(&[""]));
        assert_eq!(parse_command_args("a \"\" b"), args(&["a", "", "b"]));
    }

    #[test]
    fn apostrophes_inside_words_stay_literal() {
        assert_eq!(parse_command_args("don't stop"), args(&["don't", "stop"]));
        assert_eq!(parse_command_args("say \"don't\""), args(&["say", "don't"]));
    }

    #[test]
    fn escaped_quotes_inside_their_own_quote_become_literal() {
        assert_eq!(
            parse_command_args("\"say \\\"hi\\\"\""),
            args(&["say \"hi\""])
        );
        assert_eq!(parse_command_args("'it\\'s'"), args(&["it's"]));
        // A backslash before the other quote character is kept verbatim.
        assert_eq!(parse_command_args("\"a\\'b\""), args(&["a\\'b"]));
    }

    #[test]
    fn an_unclosed_quote_is_reread_as_literal_text() {
        assert_eq!(parse_command_args("\"hello"), args(&["\"hello"]));
        assert_eq!(
            parse_command_args("\"hello world"),
            args(&["\"hello", "world"])
        );
        assert_eq!(parse_command_args("'hello"), args(&["'hello"]));
        assert_eq!(parse_command_args("\"a\\"), args(&["\"a\\"]));
        // Quotes only open a token at its start, so this ends as two tokens.
        assert_eq!(parse_command_args("a\"b c\""), args(&["a\"b", "c\""]));
        assert_eq!(parse_command_args("\"a\"\"b\""), args(&["a\"b\""]));
        // A quote that opened mid-token is literal even next to a real quote.
        assert_eq!(parse_command_args("\\ 'x y\\"), args(&["\\", "'x", "y\\"]));
    }

    #[test]
    fn positional_and_all_args_substitution() {
        assert_eq!(substitute_args("$1 $2", &args(&["a", "b"])), "a b");
        assert_eq!(substitute_args("$1 $2 $3", &args(&["a", "b"])), "a b ");
        assert_eq!(substitute_args("$1", &[]), "");
        assert_eq!(substitute_args("$@", &args(&["a", "b"])), "a b");
        assert_eq!(
            substitute_args("$ARGUMENTS / $@", &args(&["a", "b"])),
            "a b / a b"
        );
        assert_eq!(substitute_args("$0", &args(&["a"])), "");
        assert_eq!(substitute_args("$12", &args(&["a", "b"])), "");
        assert_eq!(substitute_args("${1:-x}${2:-y}", &args(&["a"])), "ay");
    }

    #[test]
    fn defaults_apply_to_missing_and_empty_values() {
        assert_eq!(substitute_args("${1:-one}", &[]), "one");
        assert_eq!(substitute_args("${1:-one}", &args(&[""])), "one");
        assert_eq!(substitute_args("${2:-two}", &args(&["a"])), "two");
        assert_eq!(substitute_args("${0:-zero}", &args(&["a"])), "zero");
        assert_eq!(
            substitute_args("${1:-one} ${2:-two}", &args(&["", "x"])),
            "one x"
        );
        assert_eq!(substitute_args("${@:-none}", &[]), "none");
        assert_eq!(substitute_args("${@:-none}", &args(&["a", "b"])), "a b");
        assert_eq!(substitute_args("${ARGUMENTS:-none}", &[]), "none");
        assert_eq!(substitute_args("${ARGUMENTS:-none}", &args(&["a"])), "a");
    }

    #[test]
    fn slices_are_one_indexed_and_zero_clamps_to_one() {
        let values = args(&["a", "b", "c"]);
        assert_eq!(substitute_args("${@:1}", &values), "a b c");
        assert_eq!(substitute_args("${@:2}", &values), "b c");
        assert_eq!(substitute_args("${@:0}", &values), "a b c");
        assert_eq!(substitute_args("${@:2:1}", &values), "b");
        assert_eq!(substitute_args("${@:1:2}", &values), "a b");
        assert_eq!(substitute_args("${@:0:2}", &values), "a b");
        assert_eq!(substitute_args("${@:5}", &values), "");
        assert_eq!(substitute_args("${@:2:0}", &values), "");
        assert_eq!(substitute_args("${@:1}", &[]), "");
        assert_eq!(substitute_args("${@:2:}", &args(&["a", "b"])), "${@:2:}");
    }

    #[test]
    fn substitution_is_not_recursive() {
        assert_eq!(substitute_args("$1", &args(&["$2"])), "$2");
        assert_eq!(substitute_args("$1", &args(&["$@"])), "$@");
        assert_eq!(
            substitute_args("$1", &args(&["${1:-default}"])),
            "${1:-default}"
        );
        assert_eq!(substitute_args("${1:-$2}", &[]), "$2");
    }

    #[test]
    fn literal_placeholder_forms_are_left_alone() {
        // Only the `:-` form accepts `${ARGUMENTS}`; without it the text stays.
        assert_eq!(
            substitute_args("${ARGUMENTS}", &args(&["a"])),
            "${ARGUMENTS}"
        );
        assert_eq!(substitute_args("${1}", &args(&["a"])), "${1}");
        assert_eq!(substitute_args("${@}", &args(&["a"])), "${@}");
        assert_eq!(substitute_args("${1:-open", &args(&["a"])), "${1:-open");
        assert_eq!(substitute_args("cost: $ 5", &args(&["a"])), "cost: $ 5");
    }

    #[test]
    fn expand_matches_exact_names_and_arguments() {
        let templates = vec![template("greet", "Hello $1 from ${2:-earth}")];
        assert_eq!(
            expand("/greet world", &templates).as_deref(),
            Some("Hello world from earth")
        );
        assert_eq!(
            expand("/greet \"big world\" mars", &templates).as_deref(),
            Some("Hello big world from mars")
        );
        assert_eq!(
            expand("/greet", &templates).as_deref(),
            Some("Hello  from earth")
        );
        // Leading whitespace after the name is not part of the arguments.
        assert_eq!(
            expand("/greet   world", &templates).as_deref(),
            Some("Hello world from earth")
        );
        // A multi-line argument string still expands.
        assert_eq!(
            expand("/greet\nworld", &templates).as_deref(),
            Some("Hello world from earth")
        );
        assert_eq!(expand("/other", &templates), None);
        assert_eq!(expand("/greet-extra", &templates), None);
        assert_eq!(expand("hello", &templates), None);
        assert_eq!(expand("/ help", &templates), None);
        assert_eq!(expand("/", &templates), None);
    }

    #[test]
    fn template_candidates_use_names_and_one_line_descriptions() {
        let templates = vec![PromptTemplate {
            name: "review".to_string(),
            description: "Review the changes.\nSecond line is ignored.".to_string(),
            argument_hint: Some("branch".to_string()),
            content: String::new(),
            path: PathBuf::from("/prompts/review.md"),
        }];

        let candidates = command_candidates(&templates);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].name, "review");
        assert_eq!(candidates[0].description, "Review the changes.");
    }

    #[test]
    fn only_direct_markdown_children_are_discovered() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        write(&agent.join("prompts/alpha.md"), "Alpha.");
        write(&agent.join("prompts/nested/beta.md"), "Beta.");
        write(&agent.join("prompts/gamma.txt"), "Not markdown.");
        fs::create_dir_all(&cwd).unwrap();

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert_eq!(
            templates
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha"]
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn explicit_paths_may_be_nested_files_or_directories() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(&temp.path().join("extra/nested/deep.md"), "Deep.");
        write(&temp.path().join("extra/top.md"), "Top.");
        write(&temp.path().join("extra/inner/more.md"), "More.");

        let nested_file = temp.path().join("extra/nested/deep.md");
        let (templates, _) = load_tree(&agent, &cwd, &[nested_file.to_str().unwrap()], &[]);
        assert_eq!(
            templates
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["deep"]
        );

        let dir = temp.path().join("extra");
        let (templates, _) = load_tree(&agent, &cwd, &[dir.to_str().unwrap()], &[]);
        assert_eq!(
            templates
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["top"]
        );
    }

    #[test]
    fn discovery_prefers_agent_then_project_then_cli_then_settings() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();

        for (path, content) in [
            (agent.join("prompts/shared.md"), "agent"),
            (cwd.join(".pi/prompts/shared.md"), "project"),
            (temp.path().join("cli/shared.md"), "cli"),
            (temp.path().join("settings/shared.md"), "settings"),
            (agent.join("prompts/agent-only.md"), "agent-only"),
            (cwd.join(".pi/prompts/project-only.md"), "project-only"),
            (temp.path().join("cli/cli-only.md"), "cli-only"),
            (
                temp.path().join("settings/settings-only.md"),
                "settings-only",
            ),
        ] {
            write(&path, content);
        }

        let (templates, warnings) = load_tree(
            &agent,
            &cwd,
            &[temp.path().join("cli").to_str().unwrap()],
            &[temp.path().join("settings").to_str().unwrap()],
        );

        assert_eq!(
            templates
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            [
                "agent-only",
                "shared",
                "project-only",
                "cli-only",
                "settings-only",
            ]
        );
        assert_eq!(templates[1].content, "agent");
        assert_eq!(
            warnings.len(),
            3,
            "each later duplicate warns: {warnings:?}"
        );
        for warning in &warnings {
            assert!(warning.contains("prompt template name 'shared'"));
            assert!(warning.contains("conflicts"));
        }
    }

    #[test]
    fn untrusted_projects_skip_project_templates_but_keep_agent_and_explicit_ones() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        write(&agent.join("prompts/agent.md"), "Agent.");
        write(&cwd.join(".pi/prompts/project.md"), "Project.");
        write(&temp.path().join("extra/cli.md"), "Cli.");
        let cli = vec![temp.path().join("extra").to_str().unwrap().to_string()];

        let mut diagnostics = Diagnostics::new();
        let untrusted = load(&agent, &cwd, &cli, &[], false, true, &mut diagnostics);
        assert_eq!(
            untrusted
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["agent", "cli"]
        );

        let trusted = load(&agent, &cwd, &cli, &[], true, true, &mut diagnostics);
        assert_eq!(
            trusted
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["agent", "project", "cli"]
        );
    }

    #[test]
    fn a_later_duplicate_name_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        write(&agent.join("prompts/review.md"), "first");
        write(&cwd.join(".pi/prompts/review.md"), "second");

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].content, "first");
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn the_same_file_reached_twice_is_loaded_once_silently() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(&agent.join("prompts/only.md"), "One.");

        let explicit = agent.join("prompts/only.md");
        let (templates, warnings) = load_tree(&agent, &cwd, &[explicit.to_str().unwrap()], &[]);

        assert_eq!(templates.len(), 1);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn frontmatter_supplies_description_and_argument_hint() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/review.md"),
            "---\ndescription: Review the diff.\nargument-hint: \"<branch>\"\n---\n\nBody line.\n",
        );
        write(
            &agent.join("prompts/plain.md"),
            "First non-empty line.\nSecond line.\n",
        );

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(templates[0].name, "plain");
        assert_eq!(templates[0].description, "First non-empty line.");
        assert_eq!(
            templates[0].content, "First non-empty line.\nSecond line.\n",
            "a file without frontmatter keeps its body verbatim"
        );
        assert_eq!(templates[1].name, "review");
        assert_eq!(templates[1].description, "Review the diff.");
        assert_eq!(templates[1].argument_hint.as_deref(), Some("<branch>"));
        assert_eq!(templates[1].content, "Body line.");
    }

    #[test]
    fn a_missing_description_falls_back_to_a_truncated_first_line() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/fallback.md"),
            "---\nargument-hint: topic\n---\n\n\n   First text line.\nIgnored.\n",
        );
        let long = "d".repeat(DESCRIPTION_FALLBACK_CHARS + 10);
        write(
            &agent.join("prompts/long.md"),
            &format!("---\ndescription: \"\"\n---\n\n{long}\n"),
        );

        let (templates, _) = load_tree(&agent, &cwd, &[], &[]);

        assert_eq!(templates[0].description, "First text line.");
        assert_eq!(templates[0].argument_hint.as_deref(), Some("topic"));
        assert_eq!(templates[0].content, "First text line.\nIgnored.");
        assert_eq!(
            templates[1].description,
            format!("{}{}", "d".repeat(DESCRIPTION_FALLBACK_CHARS), "...")
        );
        assert_eq!(templates[1].argument_hint, None);
    }

    #[test]
    fn a_template_without_a_body_has_an_empty_description_and_content() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/empty.md"),
            "---\ndescription: x\n---\n",
        );

        let (templates, _) = load_tree(&agent, &cwd, &[], &[]);
        assert_eq!(find(&templates, "empty").content, "");
        assert_eq!(find(&templates, "empty").description, "x");

        write(&agent.join("prompts/bare.md"), "");
        let (templates, _) = load_tree(&agent, &cwd, &[], &[]);
        assert_eq!(find(&templates, "bare").description, "");
        assert_eq!(find(&templates, "bare").content, "");
    }

    #[test]
    fn crlf_and_a_byte_order_mark_are_normalized() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/crlf.md"),
            "\u{feff}---\r\ndescription: From CRLF.\r\n---\r\n\r\nLine one.\r\nLine two.\r\n",
        );

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(templates[0].description, "From CRLF.");
        assert_eq!(templates[0].content, "Line one.\nLine two.");
    }

    #[test]
    fn invalid_yaml_warns_and_skips_only_that_template() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/broken.md"),
            "---\ndescription: [unclosed\n---\nBody.\n",
        );
        write(&agent.join("prompts/fine.md"), "Fine.");

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert_eq!(
            templates
                .iter()
                .map(|template| template.name.as_str())
                .collect::<Vec<_>>(),
            ["fine"]
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("frontmatter"));
    }

    #[test]
    fn a_non_string_description_is_ignored_rather_than_failing() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &agent.join("prompts/numeric.md"),
            "---\ndescription: 42\nargument-hint: true\n---\n\nFallback line.\n",
        );

        let (templates, warnings) = load_tree(&agent, &cwd, &[], &[]);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(templates[0].description, "Fallback line.");
        assert_eq!(templates[0].argument_hint, None);
    }

    #[test]
    fn missing_and_unreadable_explicit_paths_warn_and_continue() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        write(&temp.path().join("extra/ok.md"), "Ok.");
        let text = temp.path().join("extra/not-markdown.txt");
        write(&text, "ignored");

        let (templates, warnings) = load_tree(
            &agent,
            &cwd,
            &[
                temp.path().join("missing").to_str().unwrap(),
                text.to_str().unwrap(),
                temp.path().join("extra/ok.md").to_str().unwrap(),
            ],
            &[],
        );

        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].name, "ok");
        assert_eq!(warnings.len(), 2);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("cannot read prompt template path"))
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("not a directory or markdown file"))
        );
    }

    #[test]
    fn no_prompt_templates_disables_every_source() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        write(&agent.join("prompts/agent.md"), "Agent.");
        write(&cwd.join(".pi/prompts/project.md"), "Project.");
        write(&temp.path().join("extra/cli.md"), "Cli.");

        let mut diagnostics = Diagnostics::new();
        let templates = load(
            &agent,
            &cwd,
            &[temp.path().join("extra").to_str().unwrap().to_string()],
            &[temp.path().join("extra").to_str().unwrap().to_string()],
            true,
            false,
            &mut diagnostics,
        );

        assert!(templates.is_empty());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn relative_explicit_paths_resolve_against_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let agent = temp.path().join("agent");
        let cwd = temp.path().join("project");
        write(&cwd.join("extra/relative.md"), "Relative.");

        let (templates, warnings) = load_tree(&agent, &cwd, &["extra"], &[]);

        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(templates[0].name, "relative");
    }
}

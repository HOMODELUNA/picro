//! Session persistence and context projection (spec section 10).
//!
//! A [`Session`] owns either one append-only JSONL file with an exclusive lock or
//! an in-memory entry list (`--no-session`). picro writes the pi v3 entry types it
//! produces today (`message`, `system`, `usage`, `model_change`,
//! `thinking_level_change`, `session_info`) and rebuilds the provider context from
//! the current leaf: the latest `compaction` on the branch decides which earlier
//! entries survive, `context_edit` entries rewrite or omit contributions, and
//! `branch_summary`/`custom_message` entries become user-visible messages.

pub mod compaction;
pub mod entry;
pub mod list;
pub mod paths;
pub mod store;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{SecondsFormat, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::config::Diagnostics;
use crate::error::AppError;
use crate::model::Cost;
use crate::provider::{Message, ToolCall, ToolDeclaration, Usage};

pub use entry::{
    ContentBlock, Entry, SessionCost, SessionHeader, SessionMessage, SessionTool, SessionToolRef,
    SessionUsage,
};
pub use list::{SessionSummary, list_sessions};
pub use paths::{SESSION_DIR_ENV, default_session_dir, encode_session_cwd, session_file_name};
pub use store::Store;

use entry::{SystemDiff, UserContent};

/// Current UTC time as `2026-01-01T00:00:00.000Z`.
/// The latest `session_info` name recorded in a session's entries.
///
/// Session names live in `session_info` entries rather than the header, so the
/// last one wins (spec section 10.6).
pub fn latest_name(entries: &[Entry]) -> Option<&str> {
    entries
        .iter()
        .rev()
        .find(|entry| entry.entry_type == "session_info")
        .and_then(|entry| entry.data.get("name"))
        .and_then(|value| value.as_str())
        .filter(|name| !name.is_empty())
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Current time as epoch milliseconds, the message timestamp unit.
pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Default session ID: UUIDv7.
pub fn new_session_id() -> String {
    Uuid::now_v7().to_string()
}

/// Validate a user-supplied session ID.
///
/// The accepted shape is `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$`; a
/// violation is an argument error.
pub fn validate_id(id: &str) -> Result<(), AppError> {
    let bytes = id.as_bytes();
    let valid = !bytes.is_empty()
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));

    if valid {
        Ok(())
    } else {
        Err(AppError::argument(format!(
            "invalid session id '{id}'; use only A-Z, a-z, 0-9, '-', '_' and '.', starting and ending with a letter or digit"
        )))
    }
}

/// Inputs for [`open`].
#[derive(Debug, Clone)]
pub struct OpenOptions<'a> {
    pub cwd: PathBuf,
    pub agent_dir: PathBuf,
    /// `--session-dir`.
    pub cli_session_dir: Option<PathBuf>,
    /// `PI_CODING_AGENT_SESSION_DIR`.
    pub env_session_dir: Option<PathBuf>,
    /// `settings.sessionDir`.
    pub settings_session_dir: Option<PathBuf>,
    /// `--continue`.
    pub continue_session: bool,
    /// `--session <path|id>`.
    pub session: Option<&'a str>,
    /// `--session-id <id>`.
    pub session_id: Option<&'a str>,
    /// `--no-session`.
    pub no_session: bool,
}

impl<'a> OpenOptions<'a> {
    pub fn new(cwd: impl Into<PathBuf>, agent_dir: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            agent_dir: agent_dir.into(),
            cli_session_dir: None,
            env_session_dir: None,
            settings_session_dir: None,
            continue_session: false,
            session: None,
            session_id: None,
            no_session: false,
        }
    }

    /// Read `PI_CODING_AGENT_SESSION_DIR` from the process environment.
    pub fn with_process_env(mut self) -> Self {
        self.env_session_dir = std::env::var_os(SESSION_DIR_ENV).map(PathBuf::from);
        self
    }
}

/// Open, continue, or create the session selected on the command line.
pub fn open(options: &OpenOptions<'_>, diagnostics: &mut Diagnostics) -> Result<Session, AppError> {
    if let Some(id) = options.session_id {
        validate_id(id)?;
    }

    if options.no_session {
        return Session::in_memory(&options.cwd, options.session_id);
    }

    let dir = paths::resolve_session_dir_with(
        options.cli_session_dir.as_deref(),
        options.env_session_dir.as_deref(),
        options.settings_session_dir.as_deref(),
        &options.agent_dir,
        &options.cwd,
    );

    if options.continue_session {
        let path = latest_session(&dir, &options.cwd).ok_or_else(|| {
            AppError::runtime(format!("no session to continue in {}", dir.display()))
        })?;
        return Session::open_file(&path, &options.cwd, None, diagnostics);
    }

    if let Some(value) = options.session {
        if looks_like_path(value) {
            let path = session_arg_path(value, &options.cwd)?;
            return Session::open_file(&path, &options.cwd, None, diagnostics);
        }

        let mut matches = find_sessions(&dir, value, MatchMode::Prefix);
        match matches.len() {
            0 => Session::create_in(&dir, &options.cwd, Some(value), diagnostics),
            1 => {
                let found = matches.remove(0);
                Session::open_file(&found, &options.cwd, Some(value), diagnostics)
            }
            _ => {
                let list = matches
                    .iter()
                    .map(|path| format!("  {}", path.display()))
                    .collect::<Vec<_>>()
                    .join("\n");
                Err(AppError::argument(format!(
                    "session id '{value}' is ambiguous; matches:\n{list}"
                )))
            }
        }
    } else if let Some(id) = options.session_id {
        let matches = find_sessions(&dir, id, MatchMode::Exact);
        match matches.first() {
            Some(path) => Session::open_file(path, &options.cwd, Some(id), diagnostics),
            None => Session::create_in(&dir, &options.cwd, Some(id), diagnostics),
        }
    } else {
        Session::create_in(&dir, &options.cwd, None, diagnostics)
    }
}

/// Whether a `--session` value names a file instead of an ID.
fn looks_like_path(value: &str) -> bool {
    value.contains('/')
        || value.contains('\\')
        || value.starts_with('~')
        || value.starts_with('.')
        || value.ends_with(".jsonl")
}

/// Resolve a `--session <path>` value against the cwd, expanding a leading `~`.
fn session_arg_path(value: &str, cwd: &Path) -> Result<PathBuf, AppError> {
    let expanded = if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
        let home = dirs::home_dir().ok_or_else(|| {
            AppError::runtime("cannot resolve '~' because the home directory is unknown")
        })?;
        let rest = value.trim_start_matches('~');
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            home
        } else {
            home.join(rest)
        }
    } else {
        PathBuf::from(value)
    };

    Ok(paths::resolve_against(&expanded, cwd))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchMode {
    Exact,
    Prefix,
}

/// One discovered session file.
struct SessionFile {
    path: PathBuf,
    id: String,
    cwd: String,
    modified: SystemTime,
}

/// Session files in `dir` whose header ID matches `query`.
fn find_sessions(dir: &Path, query: &str, mode: MatchMode) -> Vec<PathBuf> {
    let mut matches = Vec::new();
    for file in session_files(dir) {
        let matched = match mode {
            MatchMode::Exact => file.id == query,
            MatchMode::Prefix => file.id == query || file.id.starts_with(query),
        };
        if matched {
            matches.push(file.path);
        }
    }
    matches
}

/// The most recently modified session in `dir` for `cwd`.
///
/// Only files whose header records this cwd, or records no cwd at all, are
/// candidates; there is no fallback to an unrelated session. Ties on mtime are
/// broken by file name so the choice is deterministic.
fn latest_session(dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let mut files = session_files(dir);
    files.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| file_name(&left.path).cmp(&file_name(&right.path)))
    });

    let cwd_text = cwd.to_string_lossy();
    files
        .into_iter()
        .find(|file| file.cwd.is_empty() || file.cwd.as_str() == cwd_text)
        .map(|file| file.path)
}

fn file_name(path: &Path) -> std::ffi::OsString {
    path.file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default()
}

/// Header data and mtime for every readable session file in `dir`.
fn session_files(dir: &Path) -> Vec<SessionFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut files = Vec::new();
    for item in entries.flatten() {
        let path = item.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(header) = store::read_header(&path) else {
            continue;
        };
        let modified = item
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        files.push(SessionFile {
            path,
            id: header.id,
            cwd: header.cwd,
            modified,
        });
    }
    files
}

/// Everything printed about one assistant message before it is stored.
pub struct AssistantRecord<'a> {
    pub api: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub thinking_level: Option<&'a str>,
    pub text: &'a str,
    pub thinking: &'a str,
    pub tool_calls: &'a [ToolCall],
    pub usage: &'a Usage,
    pub cost: &'a Cost,
    pub stop_reason: &'a str,
    pub response_model: Option<&'a str>,
    pub error_message: Option<&'a str>,
}

/// One open session: file-backed with an exclusive lock, or in memory.
///
/// A new session is not written to disk until its first conversation message
/// arrives (`user` or `assistant`), mirroring pi's `_persist` / `_hasConversation`:
/// opening the interactive UI and quitting without typing anything leaves no
/// session file behind, and no resume hint to print.
#[derive(Debug)]
pub struct Session {
    id: String,
    cwd: PathBuf,
    header: SessionHeader,
    /// The file this session writes to. `None` only for `--no-session`.
    ///
    /// While `store` is `None` and this is `Some`, the session is "unflushed":
    /// its entries live in memory and the file does not exist yet.
    file: Option<PathBuf>,
    store: Option<Store>,
    entries: Vec<Entry>,
    by_id: BTreeMap<String, usize>,
    leaf_id: Option<String>,
    history: Vec<Message>,
    usage: SessionUsage,
    system_sections: BTreeMap<String, String>,
    tools: BTreeMap<String, SessionTool>,
}

impl Session {
    /// Create an in-memory session (`--no-session`).
    pub fn in_memory(cwd: &Path, id: Option<&str>) -> Result<Self, AppError> {
        let id = match id {
            Some(id) => {
                validate_id(id)?;
                id.to_string()
            }
            None => new_session_id(),
        };
        let header = SessionHeader::new(&id, cwd.to_string_lossy(), now_iso());
        Ok(Self {
            id,
            cwd: cwd.to_path_buf(),
            header,
            file: None,
            store: None,
            entries: Vec::new(),
            by_id: BTreeMap::new(),
            leaf_id: None,
            history: Vec::new(),
            usage: SessionUsage::default(),
            system_sections: BTreeMap::new(),
            tools: BTreeMap::new(),
        })
    }

    /// Open an existing file, or initialise an empty/new one with a header.
    ///
    /// The stored path is absolute so `PI_SESSION_FILE` is usable from any
    /// working directory.
    pub fn open_file(
        path: &Path,
        cwd: &Path,
        preferred_id: Option<&str>,
        diagnostics: &mut Diagnostics,
    ) -> Result<Self, AppError> {
        let path = paths::resolve_against(path, cwd);

        // A path that does not exist yet is a new session: `Store::open` would
        // create the file and write a header straight away, which is what makes
        // an empty run leave a file. Keep it in memory until the first message.
        if !path.exists() {
            let id = match preferred_id {
                Some(id) => {
                    validate_id(id)?;
                    id.to_string()
                }
                None => new_session_id(),
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    AppError::runtime(format!(
                        "cannot create the session directory {}: {err}",
                        parent.display()
                    ))
                })?;
            }
            return Self::new_at(&path, cwd, &id, diagnostics);
        }

        let (mut store, text) = Store::open(&path)?;

        if text.is_empty() {
            let id = match preferred_id {
                Some(id) => {
                    validate_id(id)?;
                    id.to_string()
                }
                None => new_session_id(),
            };
            let header = SessionHeader::new(&id, cwd.to_string_lossy(), now_iso());
            let line = serde_json::to_string(&header).map_err(|err| {
                AppError::runtime(format!("cannot encode the session header: {err}"))
            })?;
            store.append_line(&line)?;
            return Ok(Self {
                id,
                cwd: cwd.to_path_buf(),
                header,
                file: Some(store.path().to_path_buf()),
                store: Some(store),
                entries: Vec::new(),
                by_id: BTreeMap::new(),
                leaf_id: None,
                history: Vec::new(),
                usage: SessionUsage::default(),
                system_sections: BTreeMap::new(),
                tools: BTreeMap::new(),
            });
        }

        let header = store::parse_header(&text).ok_or_else(|| {
            AppError::runtime(format!(
                "session file is not a valid pi session: {}",
                path.display()
            ))
        })?;

        // A crash can leave a partial final line; start the next entry on a fresh
        // line without touching the bytes already written.
        if !text.ends_with('\n') {
            store.terminate_last_line()?;
        }

        let entries = store::parse_entries(&text);
        Ok(Self::from_entries(
            header.id.clone(),
            header,
            cwd.to_path_buf(),
            Some(store),
            entries,
            diagnostics,
        ))
    }

    /// Create a session whose file is `<dir>/<timestamp>_<id>.jsonl`.
    ///
    /// The file itself is written on the first conversation message, not here:
    /// a run that quits without chatting leaves nothing behind (pi's
    /// `_hasConversation` rule).
    pub fn create_in(
        dir: &Path,
        cwd: &Path,
        id: Option<&str>,
        diagnostics: &mut Diagnostics,
    ) -> Result<Self, AppError> {
        let id = match id {
            Some(id) => {
                validate_id(id)?;
                id.to_string()
            }
            None => new_session_id(),
        };
        let path = dir.join(session_file_name(&now_iso(), &id));
        Self::new_at(&path, cwd, &id, diagnostics)
    }

    fn from_entries(
        id: String,
        header: SessionHeader,
        cwd: PathBuf,
        store: Option<Store>,
        entries: Vec<Entry>,
        diagnostics: &mut Diagnostics,
    ) -> Self {
        let file = store.as_ref().map(|store| store.path().to_path_buf());

        let mut by_id = BTreeMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if !entry.id.is_empty() {
                by_id.insert(entry.id.clone(), index);
            }
        }
        let leaf_id = entries
            .iter()
            .rev()
            .find(|entry| !entry.id.is_empty())
            .map(|entry| entry.id.clone());

        let mut session = Self {
            id,
            cwd,
            header,
            file,
            store,
            entries,
            by_id,
            leaf_id,
            history: Vec::new(),
            usage: SessionUsage::default(),
            system_sections: BTreeMap::new(),
            tools: BTreeMap::new(),
        };

        session.refresh_context(diagnostics);
        session
    }

    /// Rebuild the provider projection from the current branch.
    ///
    /// Appends add entries but leave the projection alone, so a host that keeps
    /// one conversation across turns refreshes it after each turn.
    pub fn refresh_projection(&mut self) {
        let mut diagnostics = Diagnostics::new();
        self.refresh_context(&mut diagnostics);
    }

    /// Recompute the provider projection, cumulative usage, and effective
    /// system state from the current branch.
    fn refresh_context(&mut self, diagnostics: &mut Diagnostics) {
        let (history, usage, system_sections, tools) = {
            let chain = self.branch();
            let history = project(&chain, diagnostics);
            let usage = restored_usage(&chain);
            let mut system_sections = BTreeMap::new();
            let mut tools = BTreeMap::new();
            apply_system_state(&chain, &mut system_sections, &mut tools);
            (history, usage, system_sections, tools)
        };

        self.history = history;
        self.usage = usage;
        self.system_sections = system_sections;
        self.tools = tools;
    }

    /// Entry IDs from the root to the current leaf.
    fn branch(&self) -> Vec<&Entry> {
        let mut path = Vec::new();
        let mut visited = HashSet::new();
        let mut current = self.leaf_id.clone();

        while let Some(id) = current {
            if !visited.insert(id.clone()) {
                break;
            }
            let Some(index) = self.by_id.get(&id).copied() else {
                break;
            };
            let entry = &self.entries[index];
            current = entry.parent_id.clone();
            path.push(entry);
        }

        path.reverse();
        path
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// The session header written on the first line of the file.
    ///
    /// In-memory sessions carry the header they would have written, so JSON
    /// mode can emit the same first record for `--no-session`.
    pub fn header(&self) -> &SessionHeader {
        &self.header
    }

    /// Absolute session file path; `None` for in-memory sessions.
    ///
    /// A new session that has not been written yet still reports its path: the
    /// file is where the first message will land, and `PI_SESSION_FILE` should
    /// name the same file the tools will see. Use [`Self::is_persisted`] to ask
    /// whether it exists on disk.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Whether the session file exists on disk (as opposed to `--no-session` or
    /// a new session with no conversation yet).
    pub fn is_persisted(&self) -> bool {
        self.store.is_some()
    }

    /// Whether this session will be written to disk once it has content.
    ///
    /// True for every session except `--no-session`: a new session has a path
    /// and will create it on the first conversation message.
    pub fn persists(&self) -> bool {
        self.file.is_some()
    }

    /// Whether the in-memory entries of a not-yet-written session contain a
    /// conversation message.
    ///
    /// pi's rule: setup entries alone (model, thinking level, system prompt)
    /// stay in memory; the file appears at the first user or assistant message.
    /// Starting at the user message keeps the prompt on disk even when the
    /// first turn never completes.
    fn has_conversation(&self) -> bool {
        self.entries.iter().any(|entry| {
            matches!(
                entry.message(),
                Some(SessionMessage::User { .. }) | Some(SessionMessage::Assistant { .. })
            )
        })
    }

    /// Create the file and write the header plus every in-memory entry.
    ///
    /// Called when the first conversation message is appended to a session that
    /// has not been flushed. Nothing is written until then, which is what keeps
    /// a quit-without-chatting run from leaving a file behind.
    fn flush_new_session(&mut self) -> Result<(), AppError> {
        let Some(path) = self.file.clone() else {
            return Ok(());
        };
        let (mut store, _existing) = Store::open(&path)?;
        let header = serde_json::to_string(&self.header)
            .map_err(|err| AppError::runtime(format!("cannot encode the session header: {err}")))?;
        store.append_line(&header)?;
        for entry in &self.entries {
            let line = serde_json::to_string(entry).map_err(|err| {
                AppError::runtime(format!("cannot encode the session entry: {err}"))
            })?;
            store.append_line(&line)?;
        }
        self.store = Some(store);
        Ok(())
    }

    /// Open `path` for a session the user named but that does not exist yet.
    ///
    /// The file is not created here: `open_file` would write a header straight
    /// away. Instead the path is remembered and the header stays in memory until
    /// the first conversation message flushes it.
    fn new_at(
        path: &Path,
        cwd: &Path,
        id: &str,
        diagnostics: &mut Diagnostics,
    ) -> Result<Self, AppError> {
        validate_id(id)?;
        let header = SessionHeader::new(id, cwd.to_string_lossy(), now_iso());
        let mut session = Self {
            id: id.to_string(),
            cwd: cwd.to_path_buf(),
            header,
            file: Some(path.to_path_buf()),
            store: None,
            entries: Vec::new(),
            by_id: BTreeMap::new(),
            leaf_id: None,
            history: Vec::new(),
            usage: SessionUsage::default(),
            system_sections: BTreeMap::new(),
            tools: BTreeMap::new(),
        };
        session.refresh_context(diagnostics);
        Ok(session)
    }

    /// Provider messages restored before this run started.
    pub fn history(&self) -> &[Message] {
        &self.history
    }

    /// Cumulative usage restored from the session.
    pub fn usage(&self) -> SessionUsage {
        self.usage
    }

    /// Effective system prompt sections from the session's `system` messages.
    pub fn system_sections(&self) -> &BTreeMap<String, String> {
        &self.system_sections
    }

    /// Effective tool declarations from the session's `system` messages.
    pub fn tools(&self) -> &BTreeMap<String, SessionTool> {
        &self.tools
    }

    /// Entries appended after the header, in file order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Entries of the current branch that are still active after compaction.
    ///
    /// This is the same compaction-aware boundary [`Self::history`] is
    /// projected from, so UI replay can rebuild the transcript from entries
    /// without duplicating the branch walk or the `firstKeptEntryId` rules.
    /// The newest `compaction` entry comes first, followed by the retained
    /// entries and every later entry.
    pub fn replay_entries(&self) -> Vec<&Entry> {
        build_context_entries(&self.branch())
    }

    fn new_entry_id(&self) -> String {
        for _ in 0..100 {
            let candidate = Uuid::new_v4().simple().to_string()[..8].to_string();
            if !self.by_id.contains_key(&candidate) {
                return candidate;
            }
        }
        Uuid::new_v4().to_string()
    }

    /// Append one entry as a child of the current leaf.
    fn append_entry(
        &mut self,
        entry_type: &str,
        data: Map<String, Value>,
    ) -> Result<String, AppError> {
        let entry = Entry::new(
            entry_type,
            self.new_entry_id(),
            self.leaf_id.clone(),
            now_iso(),
            data,
        );

        let id = entry.id.clone();
        self.by_id.insert(id.clone(), self.entries.len());
        self.leaf_id = Some(id.clone());
        self.entries.push(entry);

        // A session that has a path but no store yet is not on disk. The first
        // conversation message (`user` or `assistant`) creates the file and
        // writes the header plus every entry accumulated so far; setup entries
        // alone (system prompt, model change, name) never do, so a run that
        // quits without chatting leaves no file behind.
        if let Some(store) = self.store.as_mut() {
            let last = self.entries.last().expect("the entry was just pushed");
            let line = serde_json::to_string(last).map_err(|err| {
                AppError::runtime(format!("cannot encode the session entry: {err}"))
            })?;
            store.append_line(&line)?;
        } else if self.file.is_some() && self.has_conversation() {
            self.flush_new_session()?;
        }
        Ok(id)
    }

    fn append_message(&mut self, message: SessionMessage) -> Result<String, AppError> {
        let value = serde_json::to_value(&message).map_err(|err| {
            AppError::runtime(format!("cannot encode the session message: {err}"))
        })?;
        let mut data = Map::new();
        data.insert("message".to_string(), value);
        self.append_entry("message", data)
    }

    /// Append a user message.
    pub fn append_user(&mut self, content: &str) -> Result<String, AppError> {
        self.append_user_at(content, now_ms())
    }

    /// Append a user message with an explicit timestamp.
    ///
    /// JSON mode reuses the recorded timestamp for its `message_start` and
    /// `message_end` records.
    pub fn append_user_at(&mut self, content: &str, timestamp: i64) -> Result<String, AppError> {
        self.append_message(SessionMessage::user(content, timestamp))
    }

    /// Append a complete assistant message, including provider errors and aborts.
    ///
    /// The turn's usage and cost are added to [`Session::usage`]; pi derives its
    /// totals from assistant messages, so no separate cumulative entry is written.
    pub fn append_assistant(&mut self, record: &AssistantRecord<'_>) -> Result<String, AppError> {
        let mut content = Vec::new();
        if !record.thinking.is_empty() {
            content.push(ContentBlock::thinking(record.thinking));
        }
        if !record.text.is_empty() {
            content.push(ContentBlock::text(record.text));
        }
        for call in record.tool_calls {
            content.push(ContentBlock::tool_call(call));
        }

        let usage = SessionUsage::from_turn(record.usage, record.cost);
        let id = self.append_message(SessionMessage::Assistant {
            content,
            api: record.api.to_string(),
            provider: record.provider.to_string(),
            model: record.model.to_string(),
            usage,
            stop_reason: record.stop_reason.to_string(),
            response_model: record.response_model.map(str::to_string),
            error_message: record.error_message.map(str::to_string),
            thinking_level: record.thinking_level.map(str::to_string),
            timestamp: now_ms(),
        })?;
        self.usage.add(&usage);
        Ok(id)
    }

    /// Append a tool result in the original tool-call order.
    pub fn append_tool_result(
        &mut self,
        call: &ToolCall,
        content: &str,
        is_error: bool,
        details: Option<Value>,
    ) -> Result<String, AppError> {
        self.append_message(SessionMessage::tool_result(
            call.id.clone(),
            call.name.clone(),
            content,
            is_error,
            details,
            now_ms(),
        ))
    }

    /// Append model-attributed usage that is not an assistant message.
    ///
    /// This writes pi's incremental `usage` entry shape; the totals are the sum
    /// of every assistant message and usage entry on the branch.
    pub fn append_usage(
        &mut self,
        kind: &str,
        provider: &str,
        model: &str,
        usage: &Usage,
        cost: &Cost,
        note: Option<&str>,
    ) -> Result<String, AppError> {
        let turn = SessionUsage::from_turn(usage, cost);
        let value = serde_json::to_value(turn)
            .map_err(|err| AppError::runtime(format!("cannot encode session usage: {err}")))?;
        let mut data = Map::new();
        data.insert("kind".to_string(), Value::String(kind.to_string()));
        data.insert("provider".to_string(), Value::String(provider.to_string()));
        data.insert("model".to_string(), Value::String(model.to_string()));
        data.insert("usage".to_string(), value);
        if let Some(note) = note {
            data.insert("note".to_string(), Value::String(note.to_string()));
        }
        let id = self.append_entry("usage", data)?;
        self.usage.add(&turn);
        Ok(id)
    }

    /// Record a model switch (`model_change`).
    pub fn append_model_change(
        &mut self,
        provider: &str,
        model_id: &str,
    ) -> Result<String, AppError> {
        let mut data = Map::new();
        data.insert("provider".to_string(), Value::String(provider.to_string()));
        data.insert("modelId".to_string(), Value::String(model_id.to_string()));
        self.append_entry("model_change", data)
    }

    /// Record a thinking-level switch (`thinking_level_change`).
    pub fn append_thinking_level_change(&mut self, level: &str) -> Result<String, AppError> {
        let mut data = Map::new();
        data.insert(
            "thinkingLevel".to_string(),
            Value::String(level.to_string()),
        );
        self.append_entry("thinking_level_change", data)
    }

    /// Record the session display name (`session_info`).
    pub fn append_session_info(&mut self, name: &str) -> Result<String, AppError> {
        let mut data = Map::new();
        data.insert("name".to_string(), Value::String(sanitize_name(name)));
        self.append_entry("session_info", data)
    }

    /// Append a `compaction` entry and refresh the provider projection.
    ///
    /// The entry records the structured summary, the first retained session
    /// entry, the pre-compaction context size, the summarization usage, the
    /// touched files, and a system checkpoint holding the current system
    /// prompt. The summarization usage enters the session totals through
    /// [`restored_usage`].
    pub fn append_compaction(
        &mut self,
        record: &compaction::CompactionRecord<'_>,
    ) -> Result<String, AppError> {
        let mut data = compaction::entry_data(record)?;
        // Mirror pi's system checkpoint shape: the full content is the source
        // of truth, while these fields let a reader replay the current prompt
        // and tool loadout without parsing the content string.
        if let Some(system) = data.get_mut("systemMessage").and_then(Value::as_object_mut) {
            system.insert(
                "sections".to_string(),
                serde_json::to_value(&self.system_sections).map_err(|err| {
                    AppError::runtime(format!("cannot encode system sections: {err}"))
                })?,
            );
            system.insert(
                "toolsAdded".to_string(),
                serde_json::to_value(self.tools.values().collect::<Vec<_>>()).map_err(|err| {
                    AppError::runtime(format!("cannot encode system tools: {err}"))
                })?,
            );
        }
        let id = self.append_entry("compaction", data)?;
        self.refresh_context(&mut Diagnostics::new());
        Ok(id)
    }

    /// Write only the changed system prompt sections and tool declarations.
    ///
    /// `sections` is the ordered list from [`crate::prompt::sections`]. Changed
    /// sections are stored in that order, followed by removed sections. Returns
    /// whether an entry was written. The first call writes everything; later
    /// calls write a diff against the effective state restored from the session's
    /// `system` messages.
    pub fn record_system_prompt(
        &mut self,
        sections: &[(String, String)],
        tools: &[ToolDeclaration],
    ) -> Result<bool, AppError> {
        let mut diff = SystemDiff::default();

        for (key, value) in sections {
            if self.system_sections.get(key) != Some(value) {
                diff.sections.push((key.clone(), Some(value.clone())));
            }
        }
        for key in self.system_sections.keys() {
            if !sections.iter().any(|(name, _)| name == key) {
                diff.sections.push((key.clone(), None));
            }
        }

        for declaration in tools {
            let stored = SessionTool::from_declaration(declaration);
            if self.tools.get(&stored.name) != Some(&stored) {
                diff.tools_added.push(stored);
            }
        }
        for name in self.tools.keys() {
            if !tools.iter().any(|tool| tool.name == *name) {
                diff.tools_removed.push(SessionToolRef::new(name.clone()));
            }
        }

        if diff.is_empty() {
            return Ok(false);
        }

        let mut stored_sections = Map::new();
        for (key, value) in &diff.sections {
            stored_sections.insert(
                key.clone(),
                value.clone().map(Value::String).unwrap_or(Value::Null),
            );
        }

        self.append_message(SessionMessage::System {
            content: String::new(),
            sections: stored_sections,
            tools_added: diff.tools_added.clone(),
            tools_removed: diff.tools_removed.clone(),
            timestamp: now_ms(),
        })?;

        for (key, value) in diff.sections {
            match value {
                Some(value) => {
                    self.system_sections.insert(key, value);
                }
                None => {
                    self.system_sections.remove(&key);
                }
            }
        }
        for tool in diff.tools_added {
            self.tools.insert(tool.name.clone(), tool);
        }
        for tool in diff.tools_removed {
            self.tools.remove(&tool.name);
        }

        Ok(true)
    }
}

/// Replace newline runs with one space and trim (spec section 10.6).
fn sanitize_name(name: &str) -> String {
    let mut result = String::with_capacity(name.len());
    for character in name.chars() {
        if matches!(character, '\r' | '\n') {
            if !result.ends_with(' ') {
                result.push(' ');
            }
        } else {
            result.push(character);
        }
    }
    result.trim().to_string()
}

/// Placeholder result for a tool call that has no stored result.
const MISSING_TOOL_RESULT: &str = "No result was recorded for this tool call.";

/// Wrapper pi puts around a compaction summary that reaches the model.
const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";

/// Wrapper pi puts around a branch summary that reaches the model.
const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

/// One entry's contribution to the model context, before interrupted-history
/// repair turns it into provider messages.
#[derive(Debug, Clone, PartialEq)]
enum ContextItem {
    /// A user message whose content a `context_edit` may replace.
    User(String),
    /// An assistant message; its blocks still carry thinking and tool calls.
    Assistant { content: Vec<ContentBlock> },
    /// A tool result; its metadata survives a content replacement.
    ToolResult {
        tool_call_id: String,
        name: String,
        content: Vec<ContentBlock>,
        is_error: bool,
    },
    /// A compaction or branch summary; no edit can rewrite it.
    Summary(String),
    /// A system checkpoint copied from a compaction entry.
    System(String),
}

/// A parsed `context_edit` replacement.
#[derive(Debug, Clone, PartialEq)]
enum ContextEdit {
    /// `replacement: null` removes the target from the model context.
    Omit,
    /// `replacement.content` replaces the target's content only.
    Replace(UserContent),
}

/// The active, compaction-aware entries of the current branch.
///
/// With a compaction on the path, the compaction entry comes first, then the
/// entries from `firstKeptEntryId` up to the compaction (system messages are
/// excluded there), then every entry after the compaction. Without one the whole
/// path is active.
fn build_context_entries<'a>(path: &[&'a Entry]) -> Vec<&'a Entry> {
    let Some(compaction_index) = path
        .iter()
        .rposition(|entry| entry.entry_type == "compaction")
    else {
        return path.to_vec();
    };

    let compaction = path[compaction_index];
    let first_kept = compaction
        .data
        .get("firstKeptEntryId")
        .and_then(Value::as_str);

    let mut context = vec![compaction];
    let mut found_first_kept = false;
    for entry in &path[..compaction_index] {
        if Some(entry.id.as_str()) == first_kept {
            found_first_kept = true;
        }
        if found_first_kept && !is_system_message(entry) {
            context.push(entry);
        }
    }
    context.extend_from_slice(&path[compaction_index + 1..]);
    context
}

/// Whether a `message` entry carries a system message.
fn is_system_message(entry: &Entry) -> bool {
    matches!(entry.message(), Some(SessionMessage::System { .. }))
}

/// The latest `context_edit` per target inside the active context.
fn context_edits<'a>(context: &[&'a Entry]) -> BTreeMap<&'a str, ContextEdit> {
    let mut edits = BTreeMap::new();
    for entry in context {
        if entry.entry_type != "context_edit" {
            continue;
        }
        let Some(target) = entry.data.get("targetId").and_then(Value::as_str) else {
            continue;
        };
        if let Some(edit) = parse_context_edit(entry) {
            // A later edit of the same target wins.
            edits.insert(target, edit);
        }
    }
    edits
}

/// Parse `replacement: null | { content }` into an applicable edit.
fn parse_context_edit(entry: &Entry) -> Option<ContextEdit> {
    let replacement = entry.data.get("replacement")?;
    if replacement.is_null() {
        return Some(ContextEdit::Omit);
    }
    let content = replacement.get("content")?;
    serde_json::from_value::<UserContent>(content.clone())
        .ok()
        .map(ContextEdit::Replace)
}

/// Convert the current branch into provider messages.
///
/// Two kinds of interrupted history are repaired so the result is acceptable to
/// a provider: an assistant message with no text, thinking, or tool calls is
/// skipped, and every tool call without a stored result gets an error result
/// before the next non-tool-result message. Entries dropped by compaction or by
/// a `context_edit` never contribute messages, so they never trigger that repair.
fn project(chain: &[&Entry], diagnostics: &mut Diagnostics) -> Vec<Message> {
    let context = build_context_entries(chain);
    let edits = context_edits(&context);
    let mut items = Vec::new();

    for (index, entry) in context.iter().enumerate() {
        match entry.entry_type.as_str() {
            "message" => {
                project_message(entry, edits.get(entry.id.as_str()), &mut items, diagnostics)
            }
            "custom_message" => {
                if let Some(item) = project_custom_message(entry, edits.get(entry.id.as_str())) {
                    items.push(item);
                }
            }
            "compaction" => {
                // An older compaction can survive inside the kept range; only the
                // newest one at index zero contributes a checkpoint and summary.
                if index == 0 {
                    items.extend(project_compaction(entry));
                }
            }
            "branch_summary" => {
                let summary = entry
                    .data
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|summary| !summary.is_empty());
                if let Some(summary) = summary {
                    items.push(ContextItem::Summary(format!(
                        "{BRANCH_SUMMARY_PREFIX}{summary}{BRANCH_SUMMARY_SUFFIX}"
                    )));
                }
            }
            "usage"
            | "custom"
            | "label"
            | "model_change"
            | "thinking_level_change"
            | "session_info"
            | "context_edit" => {}
            other => {
                diagnostics.warn_once(format!("unknown session entry type '{other}' is ignored"))
            }
        }
    }

    to_messages(items, diagnostics)
}

/// Project one `message` entry, applying its content edit if any.
fn project_message(
    entry: &Entry,
    edit: Option<&ContextEdit>,
    items: &mut Vec<ContextItem>,
    diagnostics: &mut Diagnostics,
) {
    let Some(message) = entry.message() else {
        diagnostics.warn_once(format!(
            "ignoring an unreadable session message (entry {})",
            entry.id
        ));
        return;
    };

    if matches!(edit, Some(ContextEdit::Omit)) {
        return;
    }

    match message {
        SessionMessage::User { content, .. } => {
            items.push(ContextItem::User(
                replace_user_content(content, edit).text(),
            ));
        }
        SessionMessage::Assistant {
            content,
            stop_reason,
            ..
        } => {
            if stop_reason == "pending" {
                return;
            }
            items.push(ContextItem::Assistant {
                content: replace_blocks(content, edit),
            });
        }
        SessionMessage::ToolResult {
            tool_call_id,
            tool_name,
            content,
            is_error,
            ..
        } => items.push(ContextItem::ToolResult {
            tool_call_id,
            name: tool_name,
            content: replace_blocks(content, edit),
            is_error,
        }),
        // A `!command` run is transcript, not context: it only reaches the model
        // when it was recorded as a user message by the shell path itself.
        SessionMessage::System { .. }
        | SessionMessage::BashExecution { .. }
        | SessionMessage::Unknown => {}
    }
}

/// Project one `custom_message` entry; its content reaches the model as a user
/// message and can be edited like one.
fn project_custom_message(entry: &Entry, edit: Option<&ContextEdit>) -> Option<ContextItem> {
    if matches!(edit, Some(ContextEdit::Omit)) {
        return None;
    }

    let content = entry
        .data
        .get("content")
        .cloned()
        .and_then(|value| serde_json::from_value::<UserContent>(value).ok())
        .unwrap_or_default();
    Some(ContextItem::User(
        replace_user_content(content, edit).text(),
    ))
}

/// Project the newest `compaction`: an optional system checkpoint followed by the
/// summary pi shows the model.
fn project_compaction(entry: &Entry) -> Vec<ContextItem> {
    let mut items = Vec::new();
    if let Some(system) = entry.data.get("systemMessage") {
        items.push(ContextItem::System(system_content(system)));
    }

    let summary = entry
        .data
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or_default();
    items.push(ContextItem::Summary(format!(
        "{COMPACTION_SUMMARY_PREFIX}{summary}{COMPACTION_SUMMARY_SUFFIX}"
    )));
    items
}

/// The text of a stored system message (`content` is a string or text blocks).
fn system_content(system: &Value) -> String {
    match system.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(content) => serde_json::from_value::<Vec<ContentBlock>>(content.clone())
            .map(|blocks| text_of(&blocks))
            .unwrap_or_default(),
        None => String::new(),
    }
}

/// Replace a user message's content when an edit applies.
fn replace_user_content(content: UserContent, edit: Option<&ContextEdit>) -> UserContent {
    match edit {
        Some(ContextEdit::Replace(replacement)) => replacement.clone(),
        _ => content,
    }
}

/// Replace a block message's content when an edit applies.
///
/// pi normalizes a string replacement for assistant and tool-result content to a
/// single text block, so a replaced assistant loses its tool calls.
fn replace_blocks(content: Vec<ContentBlock>, edit: Option<&ContextEdit>) -> Vec<ContentBlock> {
    match edit {
        Some(ContextEdit::Replace(replacement)) => replacement.clone().into_blocks(),
        _ => content,
    }
}

/// Concatenated text of the text blocks in `blocks`.
fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Turn projected items into provider messages, repairing interrupted history.
fn to_messages(items: Vec<ContextItem>, diagnostics: &mut Diagnostics) -> Vec<Message> {
    let mut messages = Vec::new();
    // Tool calls of the last assistant message that still need a result.
    let mut pending: Vec<(String, String)> = Vec::new();

    for item in items {
        match item {
            ContextItem::User(content) => {
                flush_missing_results(&mut messages, &mut pending);
                messages.push(Message::User { content });
            }
            ContextItem::Summary(content) => {
                flush_missing_results(&mut messages, &mut pending);
                messages.push(Message::User { content });
            }
            ContextItem::System(content) => {
                flush_missing_results(&mut messages, &mut pending);
                messages.push(Message::System { content });
            }
            ContextItem::Assistant { content } => {
                flush_missing_results(&mut messages, &mut pending);
                let text = text_of(&content);
                let tool_calls = content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                        } => Some(ToolCall {
                            id: id.clone(),
                            name: name.clone(),
                            arguments: arguments.clone(),
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>();

                // A provider error or abort before the first token leaves an
                // assistant message that cannot be sent back. Thinking-only
                // messages are also unusable because the provider message type
                // does not carry thinking back.
                if text.is_empty() && tool_calls.is_empty() {
                    diagnostics.warn_once("ignoring an empty assistant session message");
                    continue;
                }

                pending = tool_calls
                    .iter()
                    .map(|call| (call.id.clone(), call.name.clone()))
                    .collect();
                messages.push(Message::Assistant {
                    content: (!text.is_empty()).then_some(text),
                    tool_calls,
                });
            }
            ContextItem::ToolResult {
                tool_call_id,
                name,
                content,
                is_error,
            } => {
                pending.retain(|(id, _)| id != &tool_call_id);
                messages.push(Message::ToolResult {
                    tool_call_id,
                    name,
                    content: text_of(&content),
                    is_error,
                });
            }
        }
    }

    flush_missing_results(&mut messages, &mut pending);
    messages
}

/// Append an error result for every tool call that never got one.
fn flush_missing_results(messages: &mut Vec<Message>, pending: &mut Vec<(String, String)>) {
    for (tool_call_id, name) in pending.drain(..) {
        messages.push(Message::ToolResult {
            tool_call_id,
            name,
            content: MISSING_TOOL_RESULT.to_string(),
            is_error: true,
        });
    }
}

/// The cumulative billed usage from the whole branch.
///
/// Like pi, this sums assistant messages, `usage` entries, and the summarization
/// calls recorded on `compaction`/`branch_summary` entries. Compaction filtering
/// affects only what reaches the model, never what was billed.
fn restored_usage(chain: &[&Entry]) -> SessionUsage {
    let mut usage = SessionUsage::default();
    for entry in chain {
        if entry.entry_type == "usage"
            || entry.entry_type == "compaction"
            || entry.entry_type == "branch_summary"
        {
            if let Some(value) = entry.data.get("usage") {
                if let Ok(parsed) = serde_json::from_value::<SessionUsage>(value.clone()) {
                    usage.add(&parsed);
                }
            }
        } else if entry.entry_type == "message" {
            if let Some(SessionMessage::Assistant { usage: turn, .. }) = entry.message() {
                usage.add(&turn);
            }
        }
    }
    usage
}

/// Replay `system` messages into the effective sections and tool declarations.
fn apply_system_state(
    chain: &[&Entry],
    sections: &mut BTreeMap<String, String>,
    tools: &mut BTreeMap<String, SessionTool>,
) {
    for entry in chain {
        let Some(SessionMessage::System {
            sections: changes,
            tools_added,
            tools_removed,
            ..
        }) = entry.message()
        else {
            continue;
        };

        for (key, value) in changes {
            match value {
                Value::Null => {
                    sections.remove(&key);
                }
                Value::String(text) => {
                    sections.insert(key, text);
                }
                _ => {}
            }
        }
        for tool in tools_added {
            tools.insert(tool.name.clone(), tool);
        }
        for tool in tools_removed {
            tools.remove(&tool.name);
        }
    }
}

#[cfg(test)]
mod tests;

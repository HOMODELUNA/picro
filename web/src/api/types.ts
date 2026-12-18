/**
 * The JSON shapes the picro HTTP API returns.
 *
 * These mirror `docs/spec/01-cli.md` section 4.8 and pi-web's `lib/api-types.ts`
 * where the two overlap. Only what the page reads is typed here: a field this
 * page never touches is left out so a backend change cannot silently break it.
 */

/** A pi content block in an assistant message. */
export type ContentBlock =
  | { type: "text"; text: string }
  | { type: "thinking"; thinking: string }
  | { type: "toolCall"; id: string; name: string; arguments: Record<string, unknown> };

/** A user message, as pi records it. */
export type UserMessage = {
  role: "user";
  content: string;
  timestamp?: number;
};

/** An assistant message, as pi records it. */
export type AssistantMessage = {
  role: "assistant";
  content: ContentBlock[];
  api?: string;
  provider?: string;
  model?: string;
  stopReason?: string;
  errorMessage?: string;
  responseModel?: string;
  timestamp?: number;
  usage?: TokenUsage;
};

/** A tool result message, as pi records it. */
export type ToolResultMessage = {
  role: "toolResult";
  toolCallId: string;
  toolName: string;
  content: Array<{ type: string; text?: string }>;
  isError?: boolean;
  details?: unknown;
  timestamp?: number;
};

/** `!command` output that entered the conversation. */
export type BashExecutionMessage = {
  role: "bashExecution";
  command: string;
  output: string;
  exitCode?: number | null;
  cancelled?: boolean;
  timestamp?: number;
};

/** Anything the transcript can hold. */
export type AgentMessage =
  | UserMessage
  | AssistantMessage
  | ToolResultMessage
  | BashExecutionMessage;

/** Token accounting in pi's `Usage` shape. */
export type TokenUsage = {
  input?: number;
  output?: number;
  cacheRead?: number;
  cacheWrite?: number;
  totalTokens?: number;
  cost?: { total?: number };
};

/** One streamed assistant block update. */
export type AssistantMessageEvent =
  | { type: "start" }
  | { type: "text_start"; contentIndex: number }
  | { type: "text_delta"; contentIndex: number; delta: string }
  | { type: "text_end"; contentIndex: number; content: string }
  | { type: "thinking_start"; contentIndex: number }
  | { type: "thinking_delta"; contentIndex: number; delta: string }
  | { type: "thinking_end"; contentIndex: number; content: string }
  | { type: "toolcall_start"; contentIndex: number }
  | { type: "toolcall_delta"; contentIndex: number; delta: string }
  | {
      type: "toolcall_end";
      contentIndex: number;
      toolCall: { id: string; name: string; arguments: Record<string, unknown> };
    }
  | { type: "done"; reason: string; message: AssistantMessage }
  | { type: "error"; reason: string; error: AssistantMessage };

/** One event on `GET /api/agent/:id/events`. */
export type AgentWireEvent =
  | {
      type: "connected";
      sessionId: string;
      isStreaming: boolean;
      pendingExtensionUiIds: string[];
    }
  | { type: "heartbeat" }
  | { type: "agent_start" }
  | { type: "agent_end" }
  | { type: "agent_settled"; aborted?: boolean }
  | { type: "message_start"; message: AgentMessage }
  | {
      type: "message_update";
      assistantMessageEvent: AssistantMessageEvent;
      usage?: TokenUsage;
    }
  | { type: "message_end"; message: AgentMessage }
  | {
      type: "tool_execution_start";
      toolCallId: string;
      toolName: string;
      args?: unknown;
    }
  | {
      type: "tool_execution_update";
      toolCallId: string;
      toolName: string;
      partialResult?: unknown;
    }
  | {
      type: "tool_execution_end";
      toolCallId: string;
      toolName: string;
      result?: unknown;
      isError?: boolean;
      durationMs?: number;
    }
  | {
      type: "bash_output";
      command: string;
      output: string;
      exitCode?: number | null;
      cancelled?: boolean;
    }
  | { type: "queue_update"; followUp?: string[] }
  | { type: "auto_retry_start"; attempt: number; maxAttempts: number; errorMessage?: string }
  | { type: "auto_retry_end"; success: boolean; attempt: number }
  | { type: "compaction_start"; reason: string }
  | {
      type: "compaction_end";
      reason: string;
      errorMessage?: string;
      result?: unknown;
    }
  | { type: "prompt_done"; aborted?: boolean }
  | { type: "prompt_error"; errorMessage: string }
  | { type: "session_ended"; sessionId: string; reason?: string }
  | { type: "startup_error"; errorMessage: string };

/** `get_state` data, as the page reads it. */
export type AgentState = {
  model?: { provider?: string; id?: string; name?: string; contextWindow?: number };
  thinkingLevel?: string;
  isStreaming?: boolean;
  isCompacting?: boolean;
  sessionId?: string;
  sessionName?: string;
  sessionFile?: string;
  messageCount?: number;
  pendingMessageCount?: number;
  autoCompactionEnabled?: boolean;
  followUpMode?: string;
  /**
   * How full the model's context window is, estimated the way the server's
   * compaction threshold is. Absent when the model has no window to fill.
   */
  contextUsage?: {
    tokens: number | null;
    contextWindow: number;
    percent: number | null;
  } | null;
};

/** One command the server discovered: a prompt template or a skill. */
export type ServerCommand = {
  name: string;
  description?: string;
  source: "prompt" | "skill";
};

/** The error body every API route uses. */
export type ApiError = {
  error: string;
  code?: string;
};

/** One entry of `GET /api/sessions`. */
export type SessionInfo = {
  id: string;
  path?: string;
  cwd: string;
  name: string | null;
  created?: string;
  modified: string;
  messageCount: number;
  firstMessage: string | null;
  running?: boolean;
  live?: boolean;
};

/** A session file the server could not read. */
export type BrokenSession = {
  path: string;
  error: string;
};

/** The catalog, as `GET /api/sessions` returns it. */
export type SessionCatalog = {
  sessions: SessionInfo[];
  broken: BrokenSession[];
  runningSessionIds: string[];
  sessionListVersion: string;
};

/** A window of a session's conversation. */
export type SessionContext = {
  messages: AgentMessage[];
  entryIds: string[];
  oldestEntryId: string | null;
  hasMore: boolean;
};

/** The session id at the top of the list is the newest.
 *
 * Groups the flat catalog by working directory, newest project first, which is
 * the order the sidebar paints.
 */
export type ProjectGroup = {
  cwd: string;
  sessions: SessionInfo[];
};

/** One model in `GET /api/models`. */
export type ModelEntry = {
  provider: string;
  providerName: string;
  id: string;
  name: string;
  reasoning: boolean;
  input: string[];
  contextWindow: number;
  maxTokens: number;
};

/** The model and thinking answer `GET /api/models` returns. */
export type ModelsData = {
  /** Names keyed by `provider:id`. */
  models: Record<string, string>;
  modelList: ModelEntry[];
  defaultModel: { provider: string; modelId: string } | null;
  defaultThinkingLevel: string | null;
  thinkingLevels: Record<string, string[]>;
  isScoped: boolean;
};

/** The tool selection. */
export type ToolSettings = {
  tools: string[];
  available: string[];
};

/** A folder a session could start in. */
export type DirectoryCheck = {
  cwd: string;
  requested: string;
};

/** What a folder needs before a session loads its resources. */
export type TrustStatus = {
  requiresTrust: boolean;
  trusted: boolean;
  decision: boolean | null;
  decisionPath?: string;
  inherited: boolean;
};

/** One entry of a directory listing. */
export type FileEntry = {
  name: string;
  /** The path below the folder root, which the tree keys on. */
  path: string;
  isDir: boolean;
  /** A link whose target is outside the folders picro may read. */
  escaping: boolean;
  size: number;
};

/** A listing, a file's contents, or its metadata. */
export type FileListing = {
  path: string;
  entries: FileEntry[];
};

export type FileContents = {
  path: string;
  kind: "text" | "binary";
  text: string | null;
  size: number;
  language: string | null;
};

/** The file tree of a folder. */
export type FileIndex = {
  root: string;
  entries: Array<{ path: string; name: string; isDir: boolean }>;
  truncated: boolean;
};

/** A shell started for the page, and the folder it runs in. */
export type TerminalSession = {
  id: string;
  cwd: string;
};

/** One frame of `GET /api/terminal/:id/events`. */
export type TerminalWireEvent =
  | { type: "output"; data: string; offset: number }
  | { type: "exit"; exitCode: number }
  | { type: "closed" };

/** One changed file of a project's Git status. */
export type GitFile = {
  /** The absolute path the page asks `/api/git/diff` about. */
  filePath: string;
  /** `modified`, `added`, `deleted`, `renamed`, `untracked`, `conflict`. */
  status: string;
  indexStatus?: string;
  worktreeStatus?: string;
  /** The old path of a rename or copy. */
  originalPath?: string;
};

/** `GET /api/git/status`: the project's branch and changed files. */
export type GitStatus = {
  isGitRepository: boolean;
  repositoryRoot: string | null;
  branch?: string | null;
  files: GitFile[];
  additions: number;
  deletions: number;
};

/** `GET /api/git/diff`: one file's patch, when there is one to show. */
export type GitDiff = {
  supported: boolean;
  status?: string;
  patch?: string;
};

/** One worktree of the project's repository. */
export type WorktreeInfo = {
  path: string;
  branch: string | null;
  isMain: boolean;
};

/** `GET /api/worktrees`: the project's worktrees, for the sidebar. */
export type WorktreeList = {
  projectRoot: string | null;
  projectKey: string | null;
  isGit: boolean;
  isTopLevel: boolean;
  currentWorktreePath: string | null;
  worktrees: WorktreeInfo[];
};

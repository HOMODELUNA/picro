/**
 * The API client: one place that knows the routes, the envelope, and the errors.
 *
 * Every route answers `{success:true,data}` or `{error,code}`, so the client
 * unwraps the envelope once and turns a failure into an {@link ApiFailure} that
 * carries the server's message. The page shows that message instead of inventing
 * its own wording, which keeps picro's errors visible in the browser.
 */

import type {
  AgentMessage,
  ModelsData,
  ToolSettings,
  AgentState,
  AgentWireEvent,
  ApiError,
  ProjectGroup,
  SessionCatalog,
  SessionContext,
  FileContents,
  FileIndex,
  FileListing,
  GitDiff,
  GitStatus,
  ServerCommand,
  SessionInfo,
  TerminalSession,
  TerminalWireEvent,
  TrustStatus,
  WorktreeList,
} from "./types";

/** A failed request, with the server's own message and optional code. */
export class ApiFailure extends Error {
  readonly status: number;
  readonly code: string | undefined;

  constructor(message: string, status: number, code?: string) {
    super(message);
    this.name = "ApiFailure";
    this.status = status;
    this.code = code;
  }
}

type Envelope<T> = { success: true; data: T } | ApiError;

/** Read a response body, mapping a transport or envelope failure to ApiFailure. */
async function read<T>(response: Response): Promise<T> {
  const text = await response.text();
  let body: unknown;
  try {
    body = text ? JSON.parse(text) : null;
  } catch {
    throw new ApiFailure(
      response.ok ? "The server returned a response this page cannot read." : text || response.statusText,
      response.status,
    );
  }

  if (!response.ok) {
    const error = body as ApiError | null;
    throw new ApiFailure(
      error?.error ?? `Request failed with HTTP ${response.status}`,
      response.status,
      error?.code,
    );
  }
  return body as T;
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  let response: Response;
  try {
    response = await fetch(path, init);
  } catch (cause) {
    throw new ApiFailure(
      `Cannot reach the picro server: ${cause instanceof Error ? cause.message : String(cause)}`,
      0,
    );
  }
  return read<T>(response);
}

/** Unwrap the `{success:true,data}` envelope around a command answer. */
function envelope<T>(body: Envelope<T>): T {
  if (body && typeof body === "object" && "data" in body) {
    return body.data as T;
  }
  return body as unknown as T;
}

/** What `POST /api/agent/new` returns. */
export type NewSession = {
  sessionId: string;
  model: { provider?: string; id?: string } | null;
  thinkingLevel: string | null;
};

/**
 * Open a session in `cwd`, without sending a message.
 *
 * The page opens a session before it can stream or prompt it, so the composer is
 * usable the moment the id arrives.
 */
export async function openSession(cwd: string): Promise<NewSession> {
  const body = await request<Envelope<null> & { sessionId: string; model: unknown; thinkingLevel: unknown }>(
    "/api/agent/new",
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ cwd, type: "ensure_session" }),
    },
  );
  return {
    sessionId: body.sessionId,
    model: (body.model as NewSession["model"]) ?? null,
    thinkingLevel: (body.thinkingLevel as string | null) ?? null,
  };
}

/** Send one command and wait for the control layer's answer. */
export async function sendCommand<T = unknown>(
  sessionId: string,
  command: Record<string, unknown> & { type: string },
): Promise<T> {
  const body = await request<Envelope<T>>(`/api/agent/${encodeURIComponent(sessionId)}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(command),
  });
  return envelope<T>(body);
}

/** The state of a session, or `null` when it is not running. */
export async function readState(
  sessionId: string,
): Promise<{ running: boolean; state?: AgentState }> {
  return request<{ running: boolean; state?: AgentState }>(
    `/api/agent/${encodeURIComponent(sessionId)}`,
  );
}

/**
 * Renew a session's lease.
 *
 * A page that is watching a session says so periodically; without it the server
 * reaps the session after its idle timeout, which would close the file a running
 * tab is still reading. The reply says whether anything is running, so a hidden
 * tab knows whether it needs the event stream.
 */
export async function renewLease(
  sessionId: string,
): Promise<{ running: boolean; awaitingInput: boolean }> {
  return request<{ running: boolean; awaitingInput: boolean }>(
    `/api/agent/${encodeURIComponent(sessionId)}/lease`,
    { method: "POST" },
  );
}

/** Check a folder before a session is created in it. */
export async function validateCwd(cwd: string): Promise<string> {
  const body = await request<{ cwd: string }>("/api/cwd/validate", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ cwd }),
  });
  return body.cwd;
}

/** What a folder needs before its resources are loaded. */
export async function readTrust(cwd: string): Promise<TrustStatus> {
  return request<TrustStatus>(`/api/project-trust?cwd=${encodeURIComponent(cwd)}`);
}

/**
 * Record a trust decision.
 *
 * This is the only call that trusts a folder: reading the status never does, so a
 * page cannot trust a project by merely opening it.
 */
export async function setTrust(cwd: string, trusted: boolean): Promise<TrustStatus> {
  return request<TrustStatus>("/api/project-trust", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ cwd, trusted }),
  });
}

/** The home directory, for a folder picker's starting point. */
export async function readHome(): Promise<string> {
  const body = await request<{ home: string }>("/api/home");
  return body.home;
}

/** List a directory inside the folders picro may read. */
export async function listFiles(path: string, cwd: string): Promise<FileListing> {
  return request<FileListing>(`/api/files${encodePath(path)}${cwdQuery(cwd)}`);
}

/** Read a file's contents. */
export async function readFile(path: string, cwd: string): Promise<FileContents> {
  return request<FileContents>(`/api/files${encodePath(path)}${cwdQuery(cwd, "kind=read")}`);
}

/**
 * The URL a file is downloaded from.
 *
 * A download is a plain link rather than a fetch: the browser saves the bytes
 * itself, so a large file costs the page nothing and the server sends
 * `Content-Disposition: attachment` with the file's own name.
 */
export function fileDownloadUrl(path: string, cwd: string): string {
  return `/api/files${encodePath(path)}${cwdQuery(cwd, "kind=download")}`;
}

/**
 * The `cwd` parameter that says which project a relative path belongs to.
 *
 * The tree keys its entries by the path below the project it shows, so the
 * server has to be told which project that is: with more than one project open,
 * the same relative path can name files in either.
 */
function cwdQuery(cwd: string, extra?: string): string {
  const parts = [extra, cwd ? `cwd=${encodeURIComponent(cwd)}` : ""].filter(Boolean);
  return parts.length === 0 ? "" : `?${parts.join("&")}`;
}

/** The Git status of a project folder: branch, changes, line totals. */
export async function readGitStatus(cwd: string): Promise<GitStatus> {
  return request<GitStatus>(`/api/git/status?cwd=${encodeURIComponent(cwd)}`);
}

/** One file's patch; `supported: false` means there is no diff to show. */
export async function readGitDiff(cwd: string, path: string): Promise<GitDiff> {
  const query = new URLSearchParams({ cwd, path }).toString();
  return request<GitDiff>(`/api/git/diff?${query}`);
}

/** The project's worktrees. */
export async function readWorktrees(cwd: string): Promise<WorktreeList> {
  return request<WorktreeList>(`/api/worktrees?cwd=${encodeURIComponent(cwd)}`);
}

/** The file tree of the open folder. */
export async function readFileIndex(): Promise<FileIndex> {
  return request<FileIndex>("/api/file-index");
}

/**
 * Encode a path for a file route.
 *
 * Each segment is encoded but the separators are not: the route is a wildcard, so
 * an encoded `/` would become part of a segment name rather than a separator. The
 * leading `/` is always present — the server resolves a relative path against its
 * own folder, which is not the folder the tree is showing.
 *
 * The root of the tree is the empty path, which must produce no suffix at all:
 * `/api/files/` matches neither `/api/files` nor the wildcard route, and the
 * server answers it with `unknown_route`.
 */
function encodePath(path: string): string {
  const segments = path
    .split("/")
    .filter(Boolean)
    .map((segment) => encodeURIComponent(segment));
  return segments.length === 0 ? "" : `/${segments.join("/")}`;
}

/** The server's settings, and which keys a client may change. */
export async function readSettings(): Promise<{
  effective: Record<string, unknown>;
  raw: Record<string, unknown>;
  writable: string[];
}> {
  return request("/api/settings");
}

/** Change server-side settings; the body is the change set alone. */
export async function writeSettings(
  changes: Record<string, unknown>,
): Promise<{ effective: Record<string, unknown> }> {
  return request<{ effective: Record<string, unknown> }>("/api/settings", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(changes),
  });
}

/** The models a session may switch between. */
export async function readModels(): Promise<ModelsData> {
  return request<ModelsData>("/api/models");
}

/** The tool selection the next turn will use. */
export async function readToolSettings(): Promise<ToolSettings> {
  return request<ToolSettings>("/api/tools/settings");
}

/** Ids of sessions with a turn in progress. */
export async function readRunning(): Promise<string[]> {
  const body = await request<{ runningSessionIds?: string[] }>("/api/agent/running");
  return body.runningSessionIds ?? [];
}

/**
 * Subscribe to a session's events.
 *
 * `EventSource` reconnects on its own, and each reconnect re-sends `connected`,
 * which the caller uses to rebuild the live state. `onError` fires for a dropped
 * connection so the page can show it; the browser keeps retrying.
 */
export function streamEvents(
  sessionId: string,
  onEvent: (event: AgentWireEvent) => void,
  onError?: (error: Event) => void,
): () => void {
  const source = new EventSource(`/api/agent/${encodeURIComponent(sessionId)}/events`);
  source.onmessage = (message: MessageEvent<string>) => {
    try {
      onEvent(JSON.parse(message.data) as AgentWireEvent);
    } catch {
      // A frame this page cannot parse is not worth tearing the stream down:
      // the next event may be fine, and a reconnect would replay everything.
    }
  };
  if (onError) {
    source.onerror = onError;
  }
  return () => source.close();
}

/** Every session, grouped by project for the sidebar. */
export async function readCatalog(): Promise<SessionCatalog> {
  return request<SessionCatalog>("/api/sessions");
}

/**
 * Group sessions by working directory, the most recently used project first.
 *
 * The server returns one flat list sorted newest first; grouping here keeps the
 * ordering rule in one place the tests can read.
 */
export function groupByProject(sessions: SessionInfo[]): ProjectGroup[] {
  const groups = new Map<string, SessionInfo[]>();
  for (const session of sessions) {
    const list = groups.get(session.cwd);
    if (list) {
      list.push(session);
    } else {
      groups.set(session.cwd, [session]);
    }
  }
  // A `Map` keeps insertion order, and the input is newest-first, so the first
  // session of each group is the one that decides the project's position.
  return [...groups.entries()].map(([cwd, list]) => ({ cwd, sessions: list }));
}

/** One session with its newest window of messages. */
export async function readSession(
  sessionId: string,
): Promise<{ info: SessionInfo; context: SessionContext; leafId: string | null }> {
  return request<{ info: SessionInfo; context: SessionContext; leafId: string | null }>(
    `/api/sessions/${encodeURIComponent(sessionId)}`,
  );
}

/**
 * Delete a session by id.
 *
 * The server removes the file and shuts down its own actor first; a session
 * running a turn, or one held by another process, is refused with a `409` that
 * the caller reports rather than silently pretending the row is gone.
 */
export async function deleteSession(sessionId: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/sessions/${encodeURIComponent(sessionId)}`, {
    method: "DELETE",
  });
}

/** An older window of a session's messages. */
export async function readContext(
  sessionId: string,
  before: string,
  limit = 40,
): Promise<SessionContext> {
  return request<SessionContext>(
    `/api/sessions/${encodeURIComponent(sessionId)}/context?limit=${limit}&before=${encodeURIComponent(before)}`,
  );
}

export type { AgentMessage };

export { ApiFailure as ApiErrorClass };

/** Start a shell in the open project, sized for its terminal pane. */
export async function createTerminal(
  cwd: string,
  cols: number,
  rows: number,
): Promise<TerminalSession> {
  return request<TerminalSession>("/api/terminal", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ cwd, cols, rows }),
  });
}

/** Type into a terminal; the server writes the bytes to the pty. */
export async function writeTerminal(id: string, data: string): Promise<void> {
  await request<{ success: boolean }>(`/api/terminal/${encodeURIComponent(id)}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ type: "input", data }),
  });
}

/** Tell a terminal its window changed size. */
export async function resizeTerminal(
  id: string,
  cols: number,
  rows: number,
): Promise<void> {
  await request<{ success: boolean }>(`/api/terminal/${encodeURIComponent(id)}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ type: "resize", cols, rows }),
  });
}

/** Close a terminal and its shell. */
export async function closeTerminal(id: string): Promise<void> {
  await request<{ success: boolean }>(`/api/terminal/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
}

/**
 * Subscribe to a terminal's output stream.
 *
 * The server sends `id:` on output frames and replays what a reconnect missed,
 * so the browser's own `EventSource` reconnect resumes the screen. `onEvent`
 * receives the parsed frames; the returned function closes the stream.
 */
export function streamTerminal(
  id: string,
  onEvent: (event: TerminalWireEvent) => void,
  onError?: (event: Event) => void,
): () => void {
  const source = new EventSource(
    `/api/terminal/${encodeURIComponent(id)}/events`,
  );
  source.onmessage = (message: MessageEvent<string>) => {
    try {
      onEvent(JSON.parse(message.data) as TerminalWireEvent);
    } catch {
      // A frame the page cannot read is skipped; the stream stays open for the
      // frames that follow.
    }
  };
  if (onError) {
    source.onerror = onError;
  }
  return () => source.close();
}

/** The slash commands the server discovered: templates and skills. */
export async function readCommands(sessionId: string): Promise<ServerCommand[]> {
  // `get_commands` is an idle command; a session that is running answers with a
  // refusal, and the menu simply has no server commands to add.
  const answer = await sendCommand<{ commands?: ServerCommand[] }>(sessionId, {
    type: "get_commands",
  });
  return answer?.commands ?? [];
}

/** Run a shell command in the session's folder, as `!`/`!!` do in the TUI. */
export async function runShell(
  sessionId: string,
  command: string,
  excludeFromContext: boolean,
): Promise<{ output?: string; exitCode?: number | null; cancelled?: boolean }> {
  return sendCommand(sessionId, { type: "bash", command, excludeFromContext });
}

/** Compact the session's context, optionally with a focus instruction. */
export async function compactSession(
  sessionId: string,
  customInstructions: string | null,
): Promise<void> {
  await sendCommand(sessionId, {
    type: "compact",
    ...(customInstructions ? { customInstructions } : {}),
  });
}

/** Name the session; the name is what the sidebar and the header show. */
export async function nameSession(sessionId: string, name: string): Promise<void> {
  await sendCommand(sessionId, { type: "set_session_name", name });
}

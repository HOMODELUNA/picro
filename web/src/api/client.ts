/**
 * The API client: one place that knows the routes, the envelope, and the errors.
 *
 * Every route answers `{success:true,data}` or `{error,code}`, so the client
 * unwraps the envelope once and turns a failure into an {@link ApiFailure} that
 * carries the server's message. The page shows that message instead of inventing
 * its own wording, which keeps picro's errors visible in the browser.
 */

import type { AgentState, AgentWireEvent, ApiError } from "./types";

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

export { ApiFailure as ApiErrorClass };

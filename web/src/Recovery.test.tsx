/**
 * Stream recovery: what the page does when the connection breaks.
 *
 * A browser tab loses its stream all the time — the tab sleeps, the laptop's
 * network drops, a proxy closes an idle connection. None of that may leave the
 * page stuck on "running", and none of it may lose the session: the server keeps
 * the turn, and the page catches up when it reconnects.
 */

import { act, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import type { AgentWireEvent } from "@/api/types";

type Control = {
  emit: (event: AgentWireEvent) => void;
  drop: () => void;
  /** Commands received, by type. */
  commands: string[];
  /** Lease renewals seen. */
  leases: number;
  /** State reads seen. */
  stateReads: number;
  /** The session file the detail read returns. */
  sessionMessages: unknown[];
  /** Answer the next `get_state` with this running flag. */
  serverRunning: boolean;
  /** Whether an `EventSource` is currently open. */
  subscribed: () => boolean;
};

const CONTROL: Control = {
  emit: () => undefined,
  drop: () => undefined,
  commands: [],
  leases: 0,
  stateReads: 0,
  sessionMessages: [],
  serverRunning: true,
  subscribed: () => false,
};

function response(body: unknown, status = 200) {
  const text = JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: "",
    text: async () => text,
    json: async () => JSON.parse(text),
  } as unknown as Response;
}

function install() {
  CONTROL.commands = [];
  CONTROL.leases = 0;
  CONTROL.stateReads = 0;
  CONTROL.sessionMessages = [];
  CONTROL.serverRunning = true;

  let listener: ((event: MessageEvent<string>) => void) | null = null;
  let reportError: ((event: Event) => void) | null = null;

  CONTROL.subscribed = () => listener !== null;
  CONTROL.emit = (event) =>
    act(() => {
      listener?.({ data: JSON.stringify(event) } as MessageEvent<string>);
    });
  CONTROL.drop = () =>
    act(() => {
      reportError?.({} as Event);
    });

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.1.1", webui: true, cwd: "/work" });
      }
      if (url.startsWith("/api/project-trust")) {
        return response({ requiresTrust: false, trusted: true, decision: null, inherited: false });
      }
      if (url === "/api/models") {
        return response({
          models: { "faux:faux-1": "Faux One" },
          modelList: [
            { provider: "faux", providerName: "faux", id: "faux-1", name: "Faux One", reasoning: true, input: ["text"], contextWindow: 128000, maxTokens: 16384 },
          ],
          defaultModel: { provider: "faux", modelId: "faux-1" },
          defaultThinkingLevel: "off",
          thinkingLevels: { "faux:faux-1": ["off", "low", "medium", "high"] },
          isScoped: false,
        });
      }
      if (url === "/api/tools/settings") {
        return response({ tools: ["read", "bash", "edit", "write"], available: ["read", "bash", "edit", "write"] });
      }
      if (url === "/api/sessions") {
        return response({
          sessions: [
            {
              id: "session-1",
              cwd: "/work",
              name: null,
              modified: new Date().toISOString(),
              messageCount: 0,
              firstMessage: "hello",
            },
          ],
          broken: [],
          runningSessionIds: [],
          sessionListVersion: "v1",
        });
      }
      if (url === "/api/sessions/session-1") {
        return response({
          info: { id: "session-1" },
          context: {
            messages: CONTROL.sessionMessages,
            entryIds: CONTROL.sessionMessages.map((_, index) => `e${index}`),
            oldestEntryId: CONTROL.sessionMessages.length ? "e0" : null,
            hasMore: false,
          },
          leafId: null,
        });
      }
      if (url === "/api/agent/session-1/lease") {
        CONTROL.leases += 1;
        return response({ success: true, running: false, awaitingInput: false, subagentsActive: false });
      }
      if (url === "/api/agent/session-1" && init?.method === "POST") {
        const body = JSON.parse(String(init.body)) as { type: string };
        CONTROL.commands.push(body.type);
        return response({ success: true, data: null });
      }
      if (url === "/api/agent/session-1" && !init?.method) {
        CONTROL.stateReads += 1;
        return response({
          running: CONTROL.serverRunning,
          state: { isStreaming: CONTROL.serverRunning, sessionId: "session-1" },
        });
      }
      if (url.startsWith("/api/git/status")) {
        return response({ isGitRepository: false, repositoryRoot: null, files: [], additions: 0, deletions: 0 });
      }
      if (url.startsWith("/api/git/diff")) {
        return response({ supported: false });
      }
      if (url.startsWith("/api/worktrees")) {
        return response({ projectRoot: null, projectKey: null, isGit: false, isTopLevel: false, currentWorktreePath: null, worktrees: [] });
      }
      return response({ error: "unexpected" }, 500);
    }),
  );

  vi.stubGlobal(
    "EventSource",
    class {
      onmessage: ((message: MessageEvent<string>) => void) | null = null;
      onerror: ((event: Event) => void) | null = null;
      seen = 0;

      constructor(public readonly url: string) {
        listener = (message) => this.onmessage?.(message);
        reportError = (event) => this.onerror?.(event);
      }

      close() {
        listener = null;
        reportError = null;
      }
    },
  );
}

beforeEach(() => {
  install();
  window.history.replaceState(null, "", "/sessions/session-1");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("stream recovery", () => {
  it("re-subscribes after `connected` and rebuilds the run from the replay", async () => {
    render(<App />);
    await screen.findByLabelText("Message");
    // The stream is only open once the effect that creates it has run, and the
    // page's other first-load reads can delay that.
    await waitFor(() => expect(CONTROL.subscribed()).toBe(true));

    // The server's replay for a reconnect: the run is going, and a reply is
    // already streaming.
    CONTROL.emit({
      type: "connected",
      sessionId: "session-1",
      isStreaming: true,
      pendingExtensionUiIds: [],
    });
    CONTROL.emit({
      type: "message_start",
      message: { role: "assistant", content: [], stopReason: "pending" },
    });
    CONTROL.emit({
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "resumed" },
    });

    expect(await screen.findByText("resumed")).toBeTruthy();
    // `connected` reports the run, so the page is not stuck on "idle".
    expect(screen.getByText("running")).toBeTruthy();
  });

  it("warns when the stream drops and clears it on the next `connected`", async () => {
    render(<App />);
    await screen.findByLabelText("Message");

    CONTROL.drop();
    expect(await screen.findByText(/disconnected/)).toBeTruthy();

    CONTROL.emit({
      type: "connected",
      sessionId: "session-1",
      isStreaming: false,
      pendingExtensionUiIds: [],
    });
    await waitFor(() => expect(screen.queryByText(/disconnected/)).toBeNull());
  });

  it("re-reads the session file at agent_end so the transcript matches the server", async () => {
    render(<App />);
    await screen.findByLabelText("Message");

    CONTROL.emit({ type: "agent_start" });
    // The server has the authoritative text; the stream's copy was cut short.
    CONTROL.sessionMessages = [
      { role: "user", content: "hello" },
      { role: "assistant", content: [{ type: "text", text: "the complete answer" }], stopReason: "stop" },
    ];
    CONTROL.emit({ type: "agent_end" });

    expect(await screen.findByText("the complete answer")).toBeTruthy();
  });

  it("renews its lease while the session is open", async () => {
    render(<App />);
    await screen.findByLabelText("Message");

    await waitFor(() => expect(CONTROL.leases).toBeGreaterThan(0));
  });

  it("re-reads the state on a timer while a turn is running", async () => {
    render(<App />);
    await screen.findByLabelText("Message");
    await waitFor(() => expect(CONTROL.subscribed()).toBe(true));

    CONTROL.emit({ type: "agent_start" });
    await waitFor(() => expect(screen.getByText("running")).toBeTruthy());

    // The reconcile loop polls while a run is active, so a missed event cannot
    // leave the page waiting forever.
    await waitFor(() => expect(CONTROL.stateReads).toBeGreaterThan(0), { timeout: 8000 });
  });

  it("leaves the session running when the page goes away", async () => {
    // Unmounting releases the stream and the lease; the turn belongs to the
    // server, so nothing here may send an abort.
    const page = render(<App />);
    await screen.findByLabelText("Message");
    await waitFor(() => expect(CONTROL.subscribed()).toBe(true));

    CONTROL.emit({ type: "agent_start" });
    await waitFor(() => expect(screen.getByText("running")).toBeTruthy());

    const sent = [...CONTROL.commands];
    page.unmount();
    expect(CONTROL.commands).toEqual(sent);
    expect(CONTROL.commands).not.toContain("abort");
  });
});

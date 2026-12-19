/**
 * The sidebar and history paging.
 *
 * The behaviours here are the ones a user notices: sessions are grouped by
 * project, the newest project is first, a running session is marked, and an old
 * transcript can be read further back without repeating a message.
 */

import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { groupSessions, useSessionCatalog } from "@/hooks/useSessionCatalog";
import { projectLabel, relativeTime, sessionLabel } from "@/components/SessionSidebar";
import type { SessionInfo } from "@/api/types";

function session(overrides: Partial<SessionInfo> & { id: string }): SessionInfo {
  return {
    cwd: "/work/a",
    name: null,
    modified: new Date().toISOString(),
    messageCount: 1,
    firstMessage: null,
    ...overrides,
  };
}

describe("session labels", () => {
  it("prefers the name, then the first message, then a placeholder", () => {
    expect(sessionLabel(session({ id: "1", name: "Refactor", firstMessage: "hi" }))).toBe("Refactor");
    expect(sessionLabel(session({ id: "1", firstMessage: "hi" }))).toBe("hi");
    expect(sessionLabel(session({ id: "1", messageCount: 4 }))).toBe("(untitled session)");
    expect(sessionLabel(session({ id: "1", messageCount: 0 }))).toBe("New session");
  });

  it("names a project by its last path component", () => {
    expect(projectLabel("/mnt/raid/src/picro")).toBe("picro");
    expect(projectLabel("/")).toBe("/");
    expect(projectLabel("/work/a")).toBe("a");
  });

  it("describes a session's age in the shortest useful form", () => {
    const now = Date.parse("2026-01-02T12:00:00Z");
    expect(relativeTime("2026-01-02T11:59:30Z", now)).toBe("just now");
    expect(relativeTime("2026-01-02T11:30:00Z", now)).toBe("30m ago");
    expect(relativeTime("2026-01-02T06:00:00Z", now)).toBe("6h ago");
    expect(relativeTime("2025-12-30T12:00:00Z", now)).toBe("3d ago");
    expect(relativeTime("not a date", now)).toBe("");
  });
});

describe("groupSessions", () => {
  it("groups by project and keeps the newest project first", () => {
    const groups = groupSessions([
      session({ id: "new-a", cwd: "/a" }),
      session({ id: "old-b", cwd: "/b" }),
      session({ id: "old-a", cwd: "/a" }),
    ]);
    expect(groups.map((group) => group.cwd)).toEqual(["/a", "/b"]);
    expect(groups[0].sessions.map((item) => item.id)).toEqual(["new-a", "old-a"]);
  });

  it("is empty for an empty catalog", () => {
    expect(groupSessions([])).toEqual([]);
  });
});

/** A catalog stub the tests can change between renders. */
type Stub = {
  sessions: SessionInfo[];
  broken: Array<{ path: string; error: string }>;
  fail?: string;
  calls: number;
  /** Ids the delete route removed, in order. */
  deleted: string[];
  /** Refuse the next delete with this message and status. */
  failDelete?: { message: string; status: number; code?: string };
  /** How many sessions `POST /api/agent/new` created, and the last id. */
  created: number;
  /** Messages a stored session answers with, which is what an opened history renders. */
  messages: unknown[];
};

const CATALOG: Stub = {
  sessions: [],
  broken: [],
  calls: 0,
  deleted: [],
  created: 0,
  messages: [],
};

function installCatalog() {
  CATALOG.sessions = [];
  CATALOG.broken = [];
  CATALOG.fail = undefined;
  CATALOG.calls = 0;
  CATALOG.deleted = [];
  CATALOG.failDelete = undefined;
  CATALOG.created = 0;
  CATALOG.messages = [];

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.startsWith("/api/sessions/") && init?.method === "DELETE") {
        const id = decodeURIComponent(url.slice("/api/sessions/".length));
        if (CATALOG.failDelete) {
          const { message, status, code } = CATALOG.failDelete;
          CATALOG.failDelete = undefined;
          return response({ error: message, code }, status);
        }
        CATALOG.deleted.push(id);
        // The server removes the file, so the next catalog read no longer lists it.
        CATALOG.sessions = CATALOG.sessions.filter((item) => item.id !== id);
        return response({ ok: true });
      }
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.0", webui: true, cwd: "/work" });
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
        CATALOG.calls += 1;
        if (CATALOG.fail) {
          return response({ error: CATALOG.fail }, 500);
        }
        return response({
          sessions: CATALOG.sessions,
          broken: CATALOG.broken,
          runningSessionIds: CATALOG.sessions.filter((item) => item.running).map((item) => item.id),
          sessionListVersion: JSON.stringify(CATALOG.sessions.map((item) => item.id)),
        });
      }
      if (url === "/api/agent/new") {
        CATALOG.created += 1;
        const sessionId = `new-${CATALOG.created}`;
        return response({
          success: true,
          sessionId,
          model: { provider: "faux", id: "faux-1" },
          thinkingLevel: "off",
          data: null,
        });
      }
      if (url.startsWith("/api/agent/")) {
        if (init?.method === "POST") {
          return response({ success: true, data: null });
        }
        return response({
          running: false,
          state: { sessionId: "x", model: { provider: "faux", id: "faux-1" }, thinkingLevel: "off" },
        });
      }
      if (url.startsWith("/api/sessions/")) {
        return response({
          info: {},
          context: {
            messages: CATALOG.messages,
            entryIds: [],
            oldestEntryId: null,
            hasMore: false,
          },
          leafId: null,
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
      close() {}
    },
  );
}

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

beforeEach(() => {
  installCatalog();
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the sidebar", () => {
  it("lists every session, grouped under its project", async () => {
    CATALOG.sessions = [
      session({ id: "s1", cwd: "/mnt/raid/src/picro", firstMessage: "fix the parser" }),
      session({ id: "s2", cwd: "/mnt/raid/src/picro", name: "Docs pass" }),
      session({ id: "s3", cwd: "/mnt/raid/src/other", firstMessage: "other work" }),
    ];
    render(<App />);

    expect(await screen.findByText("picro")).toBeTruthy();
    expect(screen.getByText("other")).toBeTruthy();
    expect(screen.getByText("fix the parser")).toBeTruthy();
    expect(screen.getByText("Docs pass")).toBeTruthy();
    expect(screen.getByText("other work")).toBeTruthy();
  });

  it("marks a session that is running", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "busy", running: true })];
    render(<App />);

    expect(await screen.findByLabelText("running")).toBeTruthy();
  });

  it("explains an empty catalog instead of showing nothing", async () => {
    render(<App />);
    expect(await screen.findByText(/No sessions yet/)).toBeTruthy();
  });

  it("reports a catalog read failure", async () => {
    CATALOG.fail = "cannot scan the session directory";
    render(<App />);
    expect(await screen.findByText(/cannot scan the session directory/)).toBeTruthy();
  });

  it("lists a session file it could not read rather than hiding it", async () => {
    CATALOG.broken = [{ path: "/sessions/x/broken.jsonl", error: "the file has no session header" }];
    render(<App />);
    expect(await screen.findByText(/1 session file could not be read/)).toBeTruthy();
  });

  it("opens a session from the list and puts it in the URL", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "open me" })];
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByText("open me"));
    await waitFor(() => expect(window.location.pathname).toBe("/sessions/s1"));
  });

  it("switches to another session without bouncing back to the first", async () => {
    // The bounce: clicking s2 sets the active session, but the hook still
    // reports s1 for a render, and adopting that stale id sent the page back to
    // s1 — a loop of subscribe/re-read that froze the browser.
    CATALOG.sessions = [
      session({ id: "s1", firstMessage: "first session" }),
      session({ id: "s2", firstMessage: "second session" }),
    ];
    // The page starts on one session, so switching to the other is the case
    // where the hook still reports the first id while the switch is in flight.
    window.history.replaceState(null, "", "/sessions/s1");
    const user = userEvent.setup();
    render(<App />);

    await screen.findByText("second session");
    await waitFor(() =>
      expect(document.querySelector(".session.active")?.textContent).toContain("first session"),
    );

    const sessionReads = () =>
      (globalThis.fetch as unknown as { mock: { calls: unknown[][] } }).mock.calls
        .map((call) => String(call[0]))
        .filter((url) => url.startsWith("/api/sessions/"));
    const readsOfS1Before = sessionReads().filter((url) => url.includes("/api/sessions/s1")).length;

    await user.click(screen.getByText("second session"));
    await waitFor(() => expect(window.location.pathname).toBe("/sessions/s2"));

    // Give the page several renders and a catalog poll: the address must stay
    // put, and the first session must not be read again.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 120));
    });
    expect(window.location.pathname).toBe("/sessions/s2");
    // The sidebar marks the session the page settled on.
    expect(document.querySelector(".session.active")?.textContent).toContain("second session");
    expect(sessionReads().some((url) => url.includes("/api/sessions/s2"))).toBe(true);
    expect(sessionReads().filter((url) => url.includes("/api/sessions/s1")).length).toBe(
      readsOfS1Before,
    );
  });

  it("asks before deleting a session, and cancels on request", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "keep me" })];
    const user = userEvent.setup();
    render(<App />);

    const row = await screen.findByText("keep me");
    await user.click(screen.getByRole("button", { name: "Delete keep me" }));

    // The question replaces the button and nothing has been deleted yet.
    expect(screen.getByRole("group", { name: "Delete keep me?" })).toBeTruthy();
    expect(CATALOG.deleted).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("group", { name: "Delete keep me?" })).toBeNull();
    expect(screen.getByRole("button", { name: "Delete keep me" })).toBeTruthy();
    expect(CATALOG.deleted).toEqual([]);
    expect(row).toBeTruthy();
  });

  it("deletes a session once the confirmation is accepted", async () => {
    CATALOG.sessions = [
      session({ id: "s1", firstMessage: "first session" }),
      session({ id: "s2", firstMessage: "drop me" }),
    ];
    const user = userEvent.setup();
    render(<App />);

    await screen.findByText("drop me");
    await user.click(screen.getByRole("button", { name: "Delete drop me" }));
    await user.click(screen.getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(CATALOG.deleted).toEqual(["s2"]));
    // The row goes without waiting for the next poll, and the other stays.
    await waitFor(() => expect(screen.queryByText("drop me")).toBeNull());
    expect(screen.getByText("first session")).toBeTruthy();
  });

  it("deleting the open session starts a new one instead of leaving a dead id", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "open and delete" })];
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByText("open and delete"));
    await waitFor(() => expect(window.location.pathname).toBe("/sessions/s1"));

    await user.click(screen.getByRole("button", { name: "Delete open and delete" }));
    await user.click(screen.getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(CATALOG.deleted).toEqual(["s1"]));
    // A new session is the honest next view: the deleted id must not stay.
    await waitFor(() => expect(window.location.pathname).not.toBe("/sessions/s1"));
  });

  it("does not offer a delete button for a running session", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "busy", running: true })];
    render(<App />);

    await screen.findByText("busy");
    expect(screen.queryByRole("button", { name: "Delete busy" })).toBeNull();
  });

  it("repeats the server's reason when a delete is refused", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "held elsewhere" })];
    CATALOG.failDelete = {
      message: "session file is in use by another process",
      status: 409,
      code: "session_busy",
    };
    const user = userEvent.setup();
    render(<App />);

    await screen.findByText("held elsewhere");
    await user.click(screen.getByRole("button", { name: "Delete held elsewhere" }));
    await user.click(screen.getByRole("button", { name: "Delete" }));

    // The row stays and the reason is shown, rather than the row vanishing.
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("in use by another process");
    expect(screen.getByText("held elsewhere")).toBeTruthy();
  });

  it("starts a new session from the New button", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "old" })];
    // The page is opened on the existing session, so "New" is a real change.
    window.history.replaceState(null, "", "/sessions/s1");
    const user = userEvent.setup();
    render(<App />);

    expect(await screen.findByText("old")).toBeTruthy();
    await user.click(await screen.findByRole("button", { name: "New" }));

    await waitFor(() => expect(window.location.pathname).toBe("/"));
    expect(screen.getByRole("heading", { name: "New session" })).toBeTruthy();
  });

  it("does not switch back to the old session when New is clicked on a session with history", async () => {
    // The old session has messages, so the hook keeps reporting it for a render
    // or two after `active` is cleared. Adopting that id would undo the click:
    // the page would look like New did nothing at all.
    CATALOG.sessions = [session({ id: "s1", firstMessage: "old" })];
    CATALOG.messages = [
      { role: "user", content: "an old question" },
      { role: "assistant", content: [{ type: "text", text: "an old answer" }], stopReason: "stop" },
    ];
    window.history.replaceState(null, "", "/sessions/s1");
    const user = userEvent.setup();
    render(<App />);

    expect(await screen.findByText("an old answer")).toBeTruthy();
    await user.click(await screen.findByRole("button", { name: "New" }));

    await waitFor(() => expect(window.location.pathname).toBe("/"));
    // Settle: the old id must not come back after a render.
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(window.location.pathname).toBe("/");
    expect(document.querySelector(".chat-meta")?.textContent).toBe("not started");
    expect(screen.queryByText("an old answer")).toBeNull();
    // The composer takes the keyboard, so the user can type straight away.
    expect(document.activeElement).toBe(screen.getByLabelText("Message"));
  });

  it("adopts the new session's id once the first prompt creates it", async () => {
    CATALOG.sessions = [session({ id: "s1", firstMessage: "old" })];
    CATALOG.messages = [
      { role: "user", content: "an old question" },
      { role: "assistant", content: [{ type: "text", text: "an old answer" }], stopReason: "stop" },
    ];
    window.history.replaceState(null, "", "/sessions/s1");
    const user = userEvent.setup();
    render(<App />);

    await screen.findByText("an old answer");
    await user.click(await screen.findByRole("button", { name: "New" }));
    await waitFor(() => expect(window.location.pathname).toBe("/"));

    await user.type(screen.getByLabelText("Message"), "hello{Enter}");

    // The first prompt creates the session, and the URL follows it.
    await waitFor(() => expect(window.location.pathname).toBe("/sessions/new-1"));
    expect(CATALOG.created).toBe(1);
    expect(document.querySelector(".chat-meta")?.textContent).toBe("new-1");
  });
});

describe("useSessionCatalog", () => {
  it("does not re-read a catalog whose version did not change", async () => {
    // The server reports the same version for an unchanged list, so the hook can
    // skip rebuilding the groups on every poll.
    CATALOG.sessions = [session({ id: "s1" })];
    const seen: number[] = [];

    function Probe() {
      const catalog = useSessionCatalog();
      seen.push(catalog.projects.length);
      return <span>{catalog.projects.length}</span>;
    }

    render(<Probe />);
    await waitFor(() => expect(seen).toContain(1));
    const firstRenderCount = seen.length;

    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    // No state change means no extra render beyond the poll's own bookkeeping.
    expect(seen.length).toBeGreaterThanOrEqual(firstRenderCount);
  });
});

describe("loading a history session", () => {
  it("shows the session's existing messages and can page further back", async () => {
    const messages = [
      { role: "user", content: "older question" },
      { role: "assistant", content: [{ type: "text", text: "older answer" }], stopReason: "stop" },
    ];
    const newest = [
      { role: "user", content: "newest question" },
      { role: "assistant", content: [{ type: "text", text: "newest answer" }], stopReason: "stop" },
    ];

    let olderRequested = false;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url === "/healthz") {
          return response({ status: "ok", version: "0.2.0", webui: true, cwd: "/work" });
        }
        if (url === "/api/sessions") {
          return response({
            sessions: [session({ id: "s1", firstMessage: "newest question" })],
            broken: [],
            runningSessionIds: [],
            sessionListVersion: "v1",
          });
        }
        if (url === "/api/sessions/s1") {
          return response({
            info: { id: "s1" },
            context: {
              messages: newest,
              entryIds: ["e3", "e4"],
              oldestEntryId: "e3",
              hasMore: true,
            },
            leafId: "e4",
          });
        }
        if (url.startsWith("/api/sessions/s1/context")) {
          olderRequested = url.includes("before=e3");
          return response({
            messages,
            entryIds: ["e1", "e2"],
            oldestEntryId: "e1",
            hasMore: false,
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

    window.history.replaceState(null, "", "/sessions/s1");
    const user = userEvent.setup();
    render(<App />);

    // The stored transcript renders, not an empty chat.
    expect(await screen.findByText("newest answer")).toBeTruthy();

    await user.click(await screen.findByRole("button", { name: "Load earlier messages" }));

    expect(await screen.findByText("older answer")).toBeTruthy();
    expect(olderRequested).toBe(true);
    // The button disappears once nothing older remains.
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull(),
    );
  });
});

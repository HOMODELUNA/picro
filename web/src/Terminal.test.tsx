/**
 * The terminal dock.
 *
 * The page is driven the way a user drives it: open the dock, type into the
 * terminal, resize it, switch projects, close it. `fetch`, `EventSource`, and
 * xterm.js are fakes, so the assertions are about the protocol the panel speaks:
 * which shell it starts, in which folder, what it sends, and when it closes.
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";

const FAKE = vi.hoisted(() => {
  type DataHandler = (data: string) => void;
  type ResizeHandler = (size: { cols: number; rows: number }) => void;

  class FakeTerminal {
    static instances: FakeTerminal[] = [];
    cols = 80;
    rows = 24;
    written: string[] = [];
    dataHandlers = new Set<DataHandler>();
    resizeHandlers = new Set<ResizeHandler>();
    disposed = false;

    constructor() {
      FakeTerminal.instances.push(this);
    }

    loadAddon() {}
    open() {}

    onData(handler: DataHandler) {
      this.dataHandlers.add(handler);
      return { dispose: () => this.dataHandlers.delete(handler) };
    }

    onResize(handler: ResizeHandler) {
      this.resizeHandlers.add(handler);
      return { dispose: () => this.resizeHandlers.delete(handler) };
    }

    write(data: string) {
      this.written.push(data);
    }

    dispose() {
      this.disposed = true;
      this.dataHandlers.clear();
      this.resizeHandlers.clear();
    }

    emitData(data: string) {
      for (const handler of this.dataHandlers) {
        handler(data);
      }
    }

    emitResize(cols: number, rows: number) {
      this.cols = cols;
      this.rows = rows;
      for (const handler of [...this.resizeHandlers]) {
        handler({ cols, rows });
      }
    }

    static latest(): FakeTerminal {
      const latest = FakeTerminal.instances[FakeTerminal.instances.length - 1];
      if (!latest) {
        throw new Error("no terminal was mounted");
      }
      return latest;
    }
  }

  class FakeFitAddon {
    activate() {}
    dispose() {}
    fit() {}
    proposeDimensions() {
      return undefined;
    }
  }

  return { FakeTerminal, FakeFitAddon };
});

vi.mock("@xterm/xterm", () => ({ Terminal: FAKE.FakeTerminal }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: FAKE.FakeFitAddon }));

type TerminalRequest = {
  url: string;
  method: string;
  body: Record<string, unknown> | null;
};

type FakeStream = {
  url: string;
  closed: boolean;
  emit: (event: unknown) => void;
};

type Control = {
  supportsTerminal: boolean;
  /** Whether the build also has the file explorer, for the shared-panel tests. */
  supportsFiles: boolean;
  requests: TerminalRequest[];
  streams: FakeStream[];
  terminalId: string;
};

const CONTROL: Control = {
  supportsTerminal: true,
  supportsFiles: false,
  requests: [],
  streams: [],
  terminalId: "0123456789abcdef0123456789abcdef",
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
  CONTROL.requests = [];
  CONTROL.streams = [];
  CONTROL.supportsTerminal = true;
  CONTROL.supportsFiles = false;
  FAKE.FakeTerminal.instances = [];

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const body =
        init?.body && typeof init.body === "string"
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : null;

      if (url === "/healthz") {
        return response({ status: "ok", version: "0.1.1", webui: true, cwd: "/work/project" });
      }
      if (url === "/api/capabilities") {
        return response({
          supported: [
            { key: "chat", description: "chat" },
            { key: "projects", description: "projects" },
            ...(CONTROL.supportsFiles ? [{ key: "files", description: "files" }] : []),
            ...(CONTROL.supportsTerminal ? [{ key: "terminal", description: "terminal" }] : []),
          ],
          unsupported: CONTROL.supportsTerminal
            ? []
            : [{ key: "terminal", name: "The terminal", paths: ["/api/terminal"] }],
          product: "picro Web UI",
        });
      }
      if (url.startsWith("/api/project-trust")) {
        return response({ requiresTrust: false, trusted: true, decision: null, inherited: false });
      }
      if (url === "/api/cwd/validate") {
        const requested = String(body?.cwd ?? "");
        return response({ cwd: requested, requested });
      }
      if (url === "/api/settings") {
        return response({ effective: {}, raw: {}, writable: [] });
      }
      if (url === "/api/models") {
        return response({
          models: {},
          modelList: [],
          defaultModel: null,
          defaultThinkingLevel: null,
          thinkingLevels: {},
          isScoped: false,
        });
      }
      if (url === "/api/tools/settings") {
        return response({ tools: [], available: ["read"] });
      }
      if (url === "/api/sessions") {
        return response({ sessions: [], broken: [], runningSessionIds: [], sessionListVersion: "v" });
      }
      if (url.startsWith("/api/sessions/")) {
        return response({
          info: {},
          context: { messages: [], entryIds: [], oldestEntryId: null, hasMore: false },
          leafId: null,
        });
      }
      if (url.endsWith("/lease")) {
        return response({ success: true, running: false });
      }
      if (url.startsWith("/api/agent/")) {
        return response({ running: false, state: {} });
      }
      if (url.startsWith("/api/files")) {
        const at = url.indexOf("?");
        const path = url.slice("/api/files".length, at === -1 ? undefined : at);
        if (path === "") {
          return response({
            path: "",
            entries: [
              { name: "README.md", path: "README.md", isDir: false, escaping: false, size: 8 },
            ],
          });
        }
        return response({
          path: path.slice(1),
          kind: "text",
          text: "# Read me\n",
          size: 8,
          language: "markdown",
        });
      }
      if (url === "/api/terminal") {
        CONTROL.requests.push({ url, method, body });
        return response({ id: CONTROL.terminalId, cwd: String(body?.cwd ?? "") });
      }
      if (url.startsWith("/api/terminal/")) {
        CONTROL.requests.push({ url, method, body });
        return response({ success: true });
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
      readonly url: string;
      private record: FakeStream;

      constructor(url: string) {
        this.url = url;
        this.record = {
          url,
          closed: false,
          emit: (event: unknown) => {
            this.onmessage?.({ data: JSON.stringify(event) } as MessageEvent<string>);
          },
        };
        CONTROL.streams.push(this.record);
      }

      close() {
        this.record.closed = true;
      }
    },
  );
}

function terminalCalls(method: string) {
  return CONTROL.requests.filter(
    (request) => request.method === method && request.url.startsWith("/api/terminal"),
  );
}

async function openTerminal() {
  const user = userEvent.setup();
  render(<App />);
  const toggle = await screen.findByRole("button", { name: "Terminal" });
  await user.click(toggle);
  await screen.findByRole("region", { name: "Terminal" });
  await screen.findByText("Running");
  return user;
}

beforeEach(() => {
  install();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/");
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: false, addEventListener: () => undefined, removeEventListener: () => undefined })),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the terminal dock", () => {
  it("is absent when the server build lacks a terminal", async () => {
    CONTROL.supportsTerminal = false;
    render(<App />);

    expect(await screen.findByLabelText("Message")).toBeTruthy();
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Terminal" })).toBeNull(),
    );
    expect(CONTROL.requests.some((request) => request.url.startsWith("/api/terminal"))).toBe(false);
  });

  it("starts a shell in the open project and shows its output", async () => {
    await openTerminal();

    const create = terminalCalls("POST")[0];
    expect(create.url).toBe("/api/terminal");
    expect(create.body?.["cwd"]).toBe("/work/project");
    expect(create.body?.["cols"]).toBe(80);
    expect(create.body?.["rows"]).toBe(24);

    const stream = CONTROL.streams.find((entry) =>
      entry.url.startsWith(`/api/terminal/${CONTROL.terminalId}/events`),
    );
    expect(stream).toBeTruthy();

    stream?.emit({ type: "output", data: "hello from the shell\r\n", offset: 21 });
    await waitFor(() =>
      expect(FAKE.FakeTerminal.latest().written.join("")).toContain("hello from the shell"),
    );

    stream?.emit({ type: "exit", exitCode: 0 });
    expect(await screen.findByText("Exited (0)")).toBeTruthy();
    expect(stream?.closed).toBe(true);
  });

  it("sends typed input and resizes to the terminal's new size", async () => {
    await openTerminal();
    const terminal = FAKE.FakeTerminal.latest();

    terminal.emitData("ls -la\n");
    await waitFor(() =>
      expect(
        terminalCalls("POST").some(
          (request) =>
            request.url === `/api/terminal/${CONTROL.terminalId}` &&
            request.body?.["type"] === "input" &&
            request.body?.["data"] === "ls -la\n",
        ),
      ).toBe(true),
    );

    terminal.emitResize(132, 40);
    await waitFor(() =>
      expect(
        terminalCalls("POST").some(
          (request) =>
            request.url === `/api/terminal/${CONTROL.terminalId}` &&
            request.body?.["type"] === "resize" &&
            request.body?.["cols"] === 132 &&
            request.body?.["rows"] === 40,
        ),
      ).toBe(true),
    );
  });

  it("closes the shell when the dock is closed", async () => {
    const user = await openTerminal();
    await user.click(screen.getByRole("button", { name: "Close terminal" }));

    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Terminal" })).toBeNull(),
    );
    await waitFor(() =>
      expect(
        CONTROL.requests.some(
          (request) =>
            request.method === "DELETE" &&
            request.url === `/api/terminal/${CONTROL.terminalId}`,
        ),
      ).toBe(true),
    );
    expect(FAKE.FakeTerminal.latest().disposed).toBe(true);
    // The event stream ends with the shell, not with the next request.
    expect(CONTROL.streams.every((stream) => stream.closed)).toBe(true);
  });

  it("lives in the right-hand panel rather than under the chat", async () => {
    await openTerminal();

    const panel = screen.getByRole("complementary", { name: "Panel" });
    const terminal = screen.getByRole("region", { name: "Terminal" });
    expect(panel.contains(terminal)).toBe(true);
    // The chat column ends with the composer; the shell is not inside it.
    const chat = document.querySelector(".chat");
    expect(chat?.contains(terminal)).toBe(false);
    // The shell is a tab of the panel, next to the file preview's tab.
    expect(screen.getByRole("tab", { name: "Terminal" })).toBeTruthy();
  });

  it("keeps the shell alive while another tab is in front", async () => {
    // A terminal that unmounted when a file was previewed would be a shell that
    // died when the user turned the page. It stays mounted, hidden.
    install();
    CONTROL.supportsFiles = true;
    const user = await openTerminal();
    const terminal = FAKE.FakeTerminal.latest();

    // Opening a file adds a preview tab without disposing the terminal.
    await user.click(await screen.findByRole("button", { name: /README\.md/ }));
    await screen.findByRole("tab", { name: "README.md" });

    expect(terminal.disposed).toBe(false);
    expect(CONTROL.requests.some((request) => request.method === "DELETE")).toBe(false);

    // Switching back shows the same shell again, still one session.
    await user.click(screen.getByRole("tab", { name: "Terminal" }));
    expect(terminalCalls("POST").length).toBe(1);
  });

  it("replaces the shell when the project changes", async () => {
    const user = await openTerminal();
    const firstId = CONTROL.terminalId;
    CONTROL.terminalId = "fedcba9876543210fedcba9876543210";

    await user.click(screen.getByRole("button", { name: /\/work\/project/ }));
    const input = await screen.findByLabelText("Project folder");
    await user.clear(input);
    await user.type(input, "/work/other{Enter}");

    await waitFor(() => expect(terminalCalls("POST").length).toBe(2));
    expect(terminalCalls("POST")[1].body?.["cwd"]).toBe("/work/other");
    await waitFor(() =>
      expect(
        CONTROL.requests.some(
          (request) =>
            request.method === "DELETE" && request.url === `/api/terminal/${firstId}`,
        ),
      ).toBe(true),
    );
    await screen.findByText("Running");
  });
});

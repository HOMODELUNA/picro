/**
 * The Git panel: branch, changed files, diffs, and worktrees.
 *
 * The assertions are about what the user reads. A folder that is not a
 * repository is a note, not an error; a change's badge is its status letter; a
 * click on a file opens its patch in the right-hand panel; and a worktree list
 * appears only where the project is a repository's top level.
 */

import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import type { GitStatus, WorktreeList } from "@/api/types";

type Control = {
  status: GitStatus;
  worktrees: WorktreeList;
  patches: Record<string, { supported: boolean; status?: string; patch?: string }>;
  /** Refuse the status request with this message. */
  failStatus: string | null;
  /** Whether the server says the build supports Git. */
  supportsGit: boolean;
  requests: string[];
};

const CONTROL: Control = {
  status: {
    isGitRepository: false,
    repositoryRoot: null,
    branch: null,
    files: [],
    additions: 0,
    deletions: 0,
  },
  worktrees: {
    projectRoot: null,
    projectKey: null,
    isGit: false,
    isTopLevel: false,
    currentWorktreePath: null,
    worktrees: [],
  },
  patches: {},
  failStatus: null,
  supportsGit: true,
  requests: [],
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
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      CONTROL.requests.push(url);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.1", webui: true, cwd: "/work" });
      }
      if (url === "/api/capabilities") {
        return response({
          supported: [
            { key: "chat", description: "chat" },
            ...(CONTROL.supportsGit ? [{ key: "git", description: "git" }] : []),
          ],
          unsupported: CONTROL.supportsGit
            ? []
            : [{ key: "git", name: "Git integration", paths: ["/api/git"], plural: false }],
          product: "picro Web UI",
        });
      }
      if (url.startsWith("/api/git/status")) {
        if (CONTROL.failStatus) {
          return response({ error: CONTROL.failStatus }, 500);
        }
        return response(CONTROL.status);
      }
      if (url.startsWith("/api/git/diff")) {
        const path = new URL(url, "http://x").searchParams.get("path") ?? "";
        return response(CONTROL.patches[path] ?? { supported: false });
      }
      if (url.startsWith("/api/worktrees")) {
        return response(CONTROL.worktrees);
      }
      if (url.startsWith("/api/files")) {
        return response({ path: "", entries: [] });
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
      if (url.startsWith("/api/project-trust")) {
        return response({ requiresTrust: false, trusted: true, decision: null, inherited: false });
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
      if (url === "/api/agent/new") {
        return response({
          success: true,
          sessionId: "session-1",
          model: { provider: "faux", id: "faux-1" },
          thinkingLevel: "off",
          data: null,
        });
      }
      if (url === "/api/agent/session-1" && init?.method === "POST") {
        return response({ success: true, data: null });
      }
      if (url.startsWith("/api/agent/")) {
        return response({ running: false, state: {} });
      }
      return response({ error: "unexpected" }, 500);
    }),
  );
  vi.stubGlobal(
    "EventSource",
    class {
      onmessage: ((message: MessageEvent<string>) => void) | null = null;
      onerror: ((event: Event) => void) | null = null;
      constructor(public readonly url: string) {}
      close() {}
    },
  );
}

/** A repository with three changed files and one worktree of its own. */
function repository() {
  CONTROL.status = {
    isGitRepository: true,
    repositoryRoot: "/work",
    branch: "feat/webui",
    files: [
      {
        filePath: "/work/src/main.rs",
        status: "modified",
        indexStatus: "M",
        worktreeStatus: " ",
      },
      { filePath: "/work/notes.txt", status: "untracked", indexStatus: "?", worktreeStatus: "?" },
      { filePath: "/work/gone.rs", status: "deleted", indexStatus: "D", worktreeStatus: " " },
    ],
    additions: 12,
    deletions: 4,
  };
  CONTROL.worktrees = {
    projectRoot: "/work",
    projectKey: "/work",
    isGit: true,
    isTopLevel: true,
    currentWorktreePath: "/work",
    worktrees: [
      { path: "/work", branch: "feat/webui", isMain: true },
      { path: "/work-worktrees/other", branch: "other", isMain: false },
    ],
  };
  CONTROL.patches = {
    "/work/src/main.rs": {
      supported: true,
      status: "modified",
      patch: "diff --git a/src/main.rs b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n",
    },
  };
}

beforeEach(() => {
  install();
  CONTROL.status = {
    isGitRepository: false,
    repositoryRoot: null,
    branch: null,
    files: [],
    additions: 0,
    deletions: 0,
  };
  CONTROL.worktrees = {
    projectRoot: null,
    projectKey: null,
    isGit: false,
    isTopLevel: false,
    currentWorktreePath: null,
    worktrees: [],
  };
  CONTROL.patches = {};
  CONTROL.failStatus = null;
  CONTROL.supportsGit = true;
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the Git panel", () => {
  it("says a plain folder is not a repository instead of showing an error", async () => {
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    expect(await within(panel).findByText(/is not a Git repository/)).toBeTruthy();
    expect(within(panel).queryByRole("alert")).toBeNull();
  });

  it("shows the branch, the changes, and the line totals", async () => {
    repository();
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    expect(await within(panel).findByText("feat/webui", { selector: ".git-branch" })).toBeTruthy();

    // One row per changed file, with its status letter and its name.
    const rows = within(panel).getAllByRole("button").filter((button) =>
      button.className.includes("git-file"),
    );
    expect(
      rows.map((row) => [
        row.querySelector(".git-status")?.textContent,
        row.querySelector(".git-file-name")?.textContent,
        row.querySelector(".git-file-folder")?.textContent,
      ]),
    ).toEqual([
      ["M", "main.rs", "src"],
      ["U", "notes.txt", ""],
      ["D", "gone.rs", ""],
    ]);
    expect(within(panel).getByText("+12")).toBeTruthy();
    expect(within(panel).getByText("-4")).toBeTruthy();
    expect(within(panel).getByText("3 files")).toBeTruthy();
  });

  it("opens a file's patch in the right-hand panel", async () => {
    repository();
    const user = userEvent.setup();
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    await user.click(await within(panel).findByTitle("/work/src/main.rs"));

    // The patch arrives in its own tab, named after the file.
    const diff = await screen.findByTestId("git-diff");
    expect(diff.textContent).toContain("@@ -1 +1 @@");
    expect(diff.textContent).toContain("+new");
    expect(screen.getByRole("tab", { name: "main.rs" })).toBeTruthy();

    // Asking again for the file that has no diff says so rather than showing
    // an empty box.
    await user.click(within(panel).getByTitle("/work/notes.txt"));
    expect(await screen.findByText(/no diff to show/)).toBeTruthy();
  });

  it("says when the diff of a clean file is not available", async () => {
    repository();
    // The file has a change, but the server answers with no patch for it.
    CONTROL.patches = {};
    const user = userEvent.setup();
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    await user.click(await within(panel).findByTitle("/work/gone.rs"));
    expect(await screen.findByText(/no diff to show/)).toBeTruthy();
  });

  it("lists the project's worktrees and marks the current one", async () => {
    repository();
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    expect(await within(panel).findByText("Worktrees")).toBeTruthy();
    const current = within(panel)
      .getAllByRole("listitem")
      .find((row) => row.className.includes("worktree-row"));
    expect(current).toBeTruthy();
    expect(within(panel).getByText("other")).toBeTruthy();
    expect(within(panel).getByText("main")).toBeTruthy();
  });

  it("hides the worktree list for a subfolder of a worktree", async () => {
    repository();
    CONTROL.worktrees = { ...CONTROL.worktrees, isTopLevel: false };
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    await within(panel).findByText("feat/webui", { selector: ".git-branch" });
    // The list is a top-level answer: a subfolder would only repeat it.
    expect(within(panel).queryByText("Worktrees")).toBeNull();
  });

  it("repeats the server's message when the status request fails", async () => {
    CONTROL.failStatus = "git exploded";
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    const alert = await within(panel).findByRole("alert");
    expect(alert.textContent).toContain("git exploded");
  });

  it("is not mounted and makes no request in a build without Git", async () => {
    CONTROL.supportsGit = false;
    render(<App />);

    expect(await screen.findByLabelText("Message")).toBeTruthy();
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Git" })).toBeNull(),
    );
    expect(CONTROL.requests.some((url) => url.includes("/api/git/"))).toBe(false);
    expect(CONTROL.requests.some((url) => url.includes("/api/worktrees"))).toBe(false);
  });

  it("asks the server about the folder the page is showing", async () => {
    repository();
    render(<App />);

    const panel = await screen.findByRole("region", { name: "Git" });
    await within(panel).findByText("feat/webui", { selector: ".git-branch" });
    const status = CONTROL.requests.find((url) => url.startsWith("/api/git/status"));
    expect(status).toContain("cwd=%2Fwork");
  });
});

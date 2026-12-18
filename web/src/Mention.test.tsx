/**
 * The file panel's hover actions: `@` mentions and downloads.
 *
 * Two things these tests pin down. A mention is the path below the project root
 * with a trailing `/` for a folder, appended to whatever the composer already
 * holds rather than replacing it. A download is a plain link to the file's own
 * bytes, offered for files only.
 */

import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { appendMention, atMention } from "@/lib/mention";

type Control = {
  requests: string[];
};

const CONTROL: Control = { requests: [] };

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

const ROOT = "/work/project";

function install() {
  CONTROL.requests = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      CONTROL.requests.push(url);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.0", webui: true, cwd: ROOT });
      }
      if (url === "/api/capabilities") {
        return response({
          supported: [
            { key: "chat", description: "chat" },
            { key: "files", description: "files" },
          ],
          unsupported: [],
          product: "picro Web UI",
        });
      }
      if (url.startsWith("/api/files")) {
        const at = url.indexOf("?");
        const path = url.slice("/api/files".length, at === -1 ? undefined : at);
        const decoded = path.startsWith("/") ? path.slice(1) : path;
        if (url.includes("kind=read")) {
          return response({
            path: decoded,
            kind: "text",
            text: "# Hello\n",
            size: 8,
            language: "markdown",
          });
        }
        if (decoded === "" || decoded === "/") {
          return response({
            path: "",
            entries: [
              { name: "src", path: "src", isDir: true, escaping: false, size: 0 },
              { name: "README.md", path: "README.md", isDir: false, escaping: false, size: 8 },
            ],
          });
        }
        if (decoded === "src") {
          return response({
            path: "src",
            entries: [
              { name: "main.rs", path: "src/main.rs", isDir: false, escaping: false, size: 14 },
            ],
          });
        }
        return response({ error: "no such file or directory", code: "not_found" }, 404);
      }
      if (url === "/api/file-index") {
        return response({
          root: ROOT,
          entries: [
            { path: "src", name: "src", isDir: true },
            { path: "src/main.rs", name: "main.rs", isDir: false },
            { path: "README.md", name: "README.md", isDir: false },
          ],
          truncated: false,
        });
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
      if (url.startsWith("/api/agent/")) {
        return response({ running: false, state: {} });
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
      constructor(public readonly url: string) {}
      close() {}
    },
  );
}

beforeEach(() => {
  install();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the mention text", () => {
  it("prefixes a file's path and ends a folder's in a slash", () => {
    expect(atMention("Cargo.toml", false)).toBe("@Cargo.toml ");
    expect(atMention("src", true)).toBe("@src/ ");
    expect(atMention("src/", true)).toBe("@src/ ");
    expect(atMention("src/main.rs", false)).toBe("@src/main.rs ");
  });

  it("quotes a path that contains a space", () => {
    expect(atMention("my notes.md", false)).toBe('@"my notes.md" ');
    expect(atMention("docs and notes", true)).toBe('@"docs and notes/" ');
  });

  it("keeps what was already typed in the box", () => {
    expect(appendMention("", "@Cargo.toml ")).toBe("@Cargo.toml ");
    expect(appendMention("explain this", "@src/ ")).toBe("explain this @src/ ");
    // A trailing space is not doubled.
    expect(appendMention("explain  ", "@src/ ")).toBe("explain @src/ ");
  });
});

describe("the file panel's hover actions", () => {
  it("mentions a folder with its trailing slash", async () => {
    const user = userEvent.setup();
    render(<App />);

    const tree = await screen.findByRole("region", { name: "Files" });
    await within(tree).findByRole("button", { name: "src" });
    await user.click(within(tree).getByRole("button", { name: "Mention src" }));

    const composer = screen.getByLabelText("Message") as HTMLTextAreaElement;
    expect(composer.value).toBe("@src/ ");
    // The box takes the keyboard, so the user can go on typing.
    expect(document.activeElement).toBe(composer);
  });

  it("mentions a file and keeps the question already typed", async () => {
    const user = userEvent.setup();
    render(<App />);

    // The composer mounts once the server has answered `/healthz`, so the tree
    // is waited for first and the typing starts after.
    const tree = await screen.findByRole("region", { name: "Files" });
    await within(tree).findByRole("button", { name: "README.md" });
    const composer = screen.getByLabelText("Message") as HTMLTextAreaElement;
    await user.type(composer, "summarise");

    await user.click(within(tree).getByRole("button", { name: "Mention README.md" }));

    expect(composer.value).toBe("summarise @README.md ");
  });

  it("mentions a nested file with its path below the project", async () => {
    const user = userEvent.setup();
    render(<App />);

    const tree = await screen.findByRole("region", { name: "Files" });
    await user.click(await within(tree).findByRole("button", { name: "src" }));
    await within(tree).findByRole("button", { name: "main.rs" });
    await user.click(within(tree).getByRole("button", { name: "Mention src/main.rs" }));

    const composer = screen.getByLabelText("Message") as HTMLTextAreaElement;
    expect(composer.value).toBe("@src/main.rs ");
  });

  it("offers a download link for a file but not for a folder", async () => {
    render(<App />);

    const tree = await screen.findByRole("region", { name: "Files" });
    await within(tree).findByRole("button", { name: "README.md" });

    const download = within(tree).getByRole("link", { name: "Download README.md" });
    expect(download.getAttribute("href")).toBe(
      `/api/files/README.md?kind=download&cwd=${encodeURIComponent(ROOT)}`,
    );
    // The browser saves it under the file's own name.
    expect(download.getAttribute("download")).toBe("README.md");

    // A folder is mentioned, never downloaded.
    expect(within(tree).queryByRole("link", { name: "Download src" })).toBeNull();
    expect(within(tree).getByRole("button", { name: "Mention src" })).toBeTruthy();
  });

  it("mentions a file found through the search box", async () => {
    const user = userEvent.setup();
    render(<App />);

    const tree = await screen.findByRole("region", { name: "Files" });
    // The search reads the index; a match is a row with the same actions.
    CONTROL.requests = [];
    await user.type(within(tree).getByLabelText("Search files"), "src/main{Enter}");
    await waitFor(
      () => expect(screen.queryByRole("button", { name: "Mention src/main.rs" })).not.toBeNull(),
      { timeout: 2000 },
    );
  });
});

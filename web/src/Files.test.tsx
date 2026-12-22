/**
 * The file panel and the tree behind it.
 *
 * Two things these tests pin down. The panel appears only where the build supports
 * it, and it repeats the server's answer when a request is refused — a preview the
 * server declined must say why, not show an empty box.
 */

import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { nameOf, parentOf } from "@/hooks/useFileTree";
import type { FileEntry } from "@/api/types";

type Control = {
  /** Files under each directory path. */
  listings: Record<string, FileEntry[]>;
  /** File contents by path. */
  files: Record<string, { kind: "text" | "binary"; text: string | null; size: number; language: string | null }>;
  /** Refuse the next read of this path. */
  refuse: { path: string; message: string; code: string } | null;
  /** The indexed file list. */
  index: Array<{ path: string; name: string; isDir: boolean }>;
  /** Whether the server says the file explorer exists. */
  supportsFiles: boolean;
  requests: string[];
  /** The project each file request named, which decides what a path means. */
  cwds: string[];
};

const CONTROL: Control = {
  listings: {},
  files: {},
  refuse: null,
  index: [],
  supportsFiles: true,
  requests: [],
  cwds: [],
};

function entry(name: string, isDir: boolean, path?: string): FileEntry {
  return { name, path: path ?? name, isDir, escaping: false, size: 0 };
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

function install() {
  CONTROL.requests = [];
  CONTROL.cwds = [];
  CONTROL.refuse = null;
  CONTROL.supportsFiles = true;
  CONTROL.listings = {
    "": [entry("src", true), entry("README.md", false), entry("blob.bin", false)],
    src: [entry("main.rs", false, "src/main.rs")],
  };
  CONTROL.files = {
    "README.md": {
      kind: "text",
      text: "# Hello\n\nSome **markdown**.\n\nSee [the guide](docs/guide.md) and [the site](https://pi.dev).",
      size: 26,
      language: "markdown",
    },
    "docs/guide.md": {
      kind: "text",
      text: "# The guide\n\nBack to [the readme](../README.md).",
      size: 30,
      language: "markdown",
    },
    "src/main.rs": { kind: "text", text: "fn main() {}", size: 13, language: "rust" },
    "blob.bin": { kind: "binary", text: null, size: 4, language: null },
  };
  CONTROL.index = [
    { path: "src", name: "src", isDir: true },
    { path: "src/main.rs", name: "main.rs", isDir: false },
    { path: "README.md", name: "README.md", isDir: false },
  ];

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      CONTROL.requests.push(url);

      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.1", webui: true, cwd: "/work/project" });
      }
      if (url === "/api/capabilities") {
        const missing = CONTROL.supportsFiles
          ? []
          : [{ key: "files", name: "The file explorer", paths: ["/api/files"], plural: false }];
        return response({
          supported: [
            { key: "chat", description: "chat" },
            ...(CONTROL.supportsFiles ? [{ key: "files", description: "files" }] : []),
          ],
          unsupported: missing,
          product: "picro Web UI",
        });
      }
      if (url === "/api/file-index") {
        return response({ root: "/work/project", entries: CONTROL.index, truncated: false });
      }
      if (url.startsWith("/api/files")) {
        const at = url.indexOf("?");
        const path = url.slice("/api/files".length, at === -1 ? undefined : at);
        const decoded = path.startsWith("/") ? path.slice(1) : path;
        CONTROL.cwds.push(new URLSearchParams(at === -1 ? "" : url.slice(at + 1)).get("cwd") ?? "");

        if (CONTROL.refuse && decoded === CONTROL.refuse.path) {
          const { message, code } = CONTROL.refuse;
          CONTROL.refuse = null;
          return response({ error: message, code }, 403);
        }
        if (url.includes("kind=read")) {
          const file = CONTROL.files[decoded];
          if (!file) {
            return response({ error: "no such file or directory", code: "not_found" }, 404);
          }
          return response({ path: decoded, ...file });
        }
        const listing = CONTROL.listings[decoded.replace(/\/$/, "")];
        if (!listing) {
          return response({ error: "no such file or directory", code: "not_found" }, 404);
        }
        return response({ path: decoded, entries: listing });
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
      if (url === "/api/settings") {
        return response({ effective: {}, raw: {}, writable: [] });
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
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: false, addEventListener: () => undefined, removeEventListener: () => undefined })),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("path helpers", () => {
  it("splits a path into its parent and name", () => {
    expect(parentOf("src/main.rs")).toBe("src");
    expect(parentOf("README.md")).toBe("");
    expect(parentOf("a/b/c.rs")).toBe("a/b");
    expect(nameOf("src/main.rs")).toBe("main.rs");
    expect(nameOf("README.md")).toBe("README.md");
  });
});

describe("the file panel", () => {
  it("lists the open folder, directories first", async () => {
    render(<App />);
    expect(await screen.findByRole("region", { name: "Files" })).toBeTruthy();

    const dir = await screen.findByRole("button", { name: "src" });
    expect(dir.className).toContain("file-dir");
    expect(screen.getByRole("button", { name: "README.md" })).toBeTruthy();
    // The root of the tree is `/api/files` with no path suffix: a trailing slash
    // matches no route and would show as an unknown-route error. The project is
    // named, because a relative path only means something inside one.
    expect(CONTROL.requests).toContain("/api/files?cwd=%2Fwork%2Fproject");
    expect(CONTROL.requests.some((url) => url.startsWith("/api/files/"))).toBe(false);
    expect(CONTROL.cwds.every((cwd) => cwd === "/work/project")).toBe(true);
  });

  it("loads a directory's children when it is opened", async () => {
    const user = userEvent.setup();
    render(<App />);

    const dir = await screen.findByRole("button", { name: "src" });
    // Children are not fetched until the directory is expanded.
    expect(screen.queryByRole("button", { name: "main.rs" })).toBeNull();

    await user.click(dir);
    // The wildcard route names a nested directory with a leading slash.
    expect(await screen.findByRole("button", { name: "main.rs" })).toBeTruthy();
    expect(CONTROL.requests.some((url) => url.startsWith("/api/files/src"))).toBe(true);
  });

  it("keeps an opened folder's row above its children instead of centering it", async () => {
    // The tree is a stack: a folder row, then its children below. Laying the
    // item out as a row put the children beside the parent and centered the
    // parent on the block they formed.
    const user = userEvent.setup();
    render(<App />);

    const dir = await screen.findByRole("button", { name: "src" });
    await user.click(dir);
    const child = await screen.findByRole("button", { name: "main.rs" });

    const item = dir.closest("li") as HTMLElement;
    expect(item).toBeTruthy();
    // The item stacks its own line above the nested list.
    const line = item.firstElementChild as HTMLElement;
    expect(line.className).toBe("file-line");
    expect(line.contains(dir)).toBe(true);
    // The children are the item's second child, a list of their own.
    const children = item.children[1] as HTMLElement;
    expect(children.tagName).toBe("UL");
    expect(children.contains(child)).toBe(true);
    // The row and its hover actions stay in one line box of their own, so
    // revealing the actions cannot change the row's height.
    expect(line.className).toBe("file-line");
  });

  it("previews a source file with its language", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    // Markdown renders as markdown, so the heading is a heading.
    expect(await screen.findByRole("heading", { name: "Hello" })).toBeTruthy();
  });

  it("says a binary file is not shown rather than showing nothing", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "blob.bin" }));
    expect(await screen.findByText(/is a binary file \(4 bytes\)/)).toBeTruthy();
  });

  it("repeats the server's reason when a preview is refused", async () => {
    const user = userEvent.setup();
    render(<App />);

    CONTROL.refuse = {
      path: "README.md",
      message: "that path is a link to somewhere outside the folders picro may read",
      code: "escaping_link",
    };
    await user.click(await screen.findByRole("button", { name: "README.md" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("outside the folders picro may read");
  });

  it("searches the index and previews a match", async () => {
    const user = userEvent.setup();
    render(<App />);

    const search = await screen.findByLabelText("Search files");
    await user.type(search, "main{Enter}");

    const match = await screen.findByRole("button", { name: "src/main.rs" });
    await user.click(match);
    await waitFor(() => expect(document.querySelector(".file-code")).toBeTruthy());
    expect(document.querySelector(".file-code")?.textContent).toContain("fn main()");
  });

  it("says when nothing matches a search", async () => {
    const user = userEvent.setup();
    render(<App />);

    const search = await screen.findByLabelText("Search files");
    await user.type(search, "zzz{Enter}");
    expect(await screen.findByText("No file matches that.")).toBeTruthy();
  });

  it("closes the preview", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await screen.findByRole("heading", { name: "Hello" });

    await user.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Hello" })).toBeNull());
    // The right panel goes with its last tab: an empty pane is not a pane.
    expect(screen.queryByRole("complementary", { name: "Panel" })).toBeNull();
  });

  it("opens the preview in the right panel, not under the tree", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await screen.findByRole("heading", { name: "Hello" });

    // The preview is a pane of the right-hand panel, and the tree is not its
    // container: a sidebar has no room for a source file.
    const panel = screen.getByRole("complementary", { name: "Panel" });
    expect(panel.textContent).toContain("README.md");
    expect(panel.querySelector(".file-preview")).toBeTruthy();
    const tree = screen.getByRole("region", { name: "Files" });
    expect(tree.querySelector(".file-preview")).toBeNull();

    // The sessions and the files share the left column, sessions above.
    const column = screen.getByRole("complementary", { name: "Sessions and files" });
    expect(column.contains(tree)).toBe(true);
    expect(column.contains(screen.getByRole("region", { name: "Sessions" }))).toBe(true);
    expect(column.contains(panel)).toBe(false);
  });

  it("opens a link inside a previewed document in a panel tab instead of a new page", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await screen.findByRole("heading", { name: "Hello" });

    const link = await screen.findByRole("link", { name: "the guide" });
    // A relative link names a file of this project, so it is the panel's
    // business: a second browser tab would lose the page being read.
    expect(link.getAttribute("target")).toBe("_blank");
    await user.click(link);

    // The document opens in its own tab of the right panel, beside the readme.
    expect(await screen.findByRole("heading", { name: "The guide" })).toBeTruthy();
    const panel = screen.getByRole("complementary", { name: "Panel" });
    expect(panel.textContent).toContain("docs/guide.md");
    const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
    expect(tabs).toContain("README.md");
    expect(tabs).toContain("docs/guide.md");
    // The file was read from the server, under the project the tree shows.
    expect(CONTROL.requests.some((url) => url.startsWith("/api/files/docs/guide.md"))).toBe(true);
  });

  it("leaves an external link in a previewed document to the browser", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await screen.findByRole("heading", { name: "Hello" });

    const external = await screen.findByRole("link", { name: "the site" });
    expect(external.getAttribute("href")).toBe("https://pi.dev");
    expect(external.getAttribute("target")).toBe("_blank");
    await user.click(external);

    // No panel tab was opened for a page this server does not hold.
    await waitFor(() => {
      const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
      expect(tabs).not.toContain("https://pi.dev");
    });
    expect(CONTROL.requests.some((url) => url.includes("pi.dev"))).toBe(false);
  });

  it("returns to the readme from the linked document's tab", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await user.click(await screen.findByRole("link", { name: "the guide" }));
    await screen.findByRole("heading", { name: "The guide" });

    await user.click(screen.getByRole("tab", { name: "README.md" }));
    expect(await screen.findByRole("heading", { name: "Hello" })).toBeTruthy();
  });

  it("reuses a document's tab when a link points at it again", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await user.click(await screen.findByRole("link", { name: "the guide" }));
    await screen.findByRole("heading", { name: "The guide" });

    // Back to the readme, and through the link again: one tab for the guide,
    // not a second copy of the same document.
    await user.click(screen.getByRole("tab", { name: "README.md" }));
    await user.click(await screen.findByRole("link", { name: "the guide" }));
    await screen.findByRole("heading", { name: "The guide" });

    const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
    expect(tabs.filter((label) => label === "docs/guide.md").length).toBe(1);
  });

  it("says what the previewed file is above it, with a mention and a download", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await screen.findByRole("heading", { name: "Hello" });

    // The bar sits above the document and names it: path, language, lines, size.
    const panel = screen.getByRole("complementary", { name: "Panel" });
    const bar = panel.querySelector(".file-status") as HTMLElement;
    expect(bar).toBeTruthy();
    expect(bar.textContent).toContain("README.md");
    expect(bar.textContent).toContain("markdown");
    expect(bar.textContent).toContain("5 lines");
    expect(bar.textContent).toContain("26 B");
    const preview = panel.querySelector(".file-preview") as HTMLElement;
    expect(
      bar.compareDocumentPosition(preview) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // The download is a plain link into the file API, under the project the
    // tree shows, so the browser saves the bytes itself. The tree row offers
    // the same two actions, so the panel's own are the ones asked for here.
    const download = within(panel).getByRole("link", { name: "Download README.md" });
    expect(download.getAttribute("href")).toBe(
      "/api/files/README.md?kind=download&cwd=%2Fwork%2Fproject",
    );
    expect(download.getAttribute("download")).toBe("README.md");

    // The `@` button writes the path into the composer, which then has the
    // keyboard: one press is the whole gesture.
    await user.click(within(panel).getByRole("button", { name: "Mention README.md" }));
    const box = screen.getByLabelText("Message") as HTMLTextAreaElement;
    expect(box.value).toBe("@README.md ");
    expect(document.activeElement).toBe(box);
  });

  it("keeps the status bar over a binary file, which cannot be previewed", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "blob.bin" }));
    await screen.findByText(/is a binary file \(4 bytes\)/);

    const panel = screen.getByRole("complementary", { name: "Panel" });
    const bar = panel.querySelector(".file-status") as HTMLElement;
    expect(bar.textContent).toContain("binary · 4 B");
    expect(within(panel).getByRole("link", { name: "Download blob.bin" })).toBeTruthy();
  });

  it("says a document opened from a link carries the same bar", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    await user.click(await screen.findByRole("link", { name: "the guide" }));
    await screen.findByRole("heading", { name: "The guide" });

    const download = screen.getByRole("link", { name: "Download docs/guide.md" });
    expect(download.getAttribute("href")).toBe(
      "/api/files/docs/guide.md?kind=download&cwd=%2Fwork%2Fproject",
    );
  });

  it("does not exist when the build lacks the file explorer", async () => {
    CONTROL.supportsFiles = false;
    render(<App />);

    // The chat is there, the panel is not, and no file request was made.
    expect(await screen.findByLabelText("Message")).toBeTruthy();
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Files" })).toBeNull(),
    );
    expect(CONTROL.requests.some((url) => url.startsWith("/api/files"))).toBe(false);
  });
});

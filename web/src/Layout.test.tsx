/**
 * The dividers: sessions over files, chat beside the panel.
 *
 * Two panes that share a screen are never both the right size, so the line
 * between them is draggable. These tests drive that line the way a hand does —
 * pointer down, move, up — and the way a keyboard does, then check that the
 * panes take the space and that a reload remembers it.
 */

import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import {
  clampGitHeight,
  clampRightWidth,
  clampSessionsHeight,
  defaultGitHeight,
  defaultRightWidth,
  defaultSessionsHeight,
  readLayout,
} from "@/hooks/useLayout";

/**
 * Whether the build under test has the Git panel.
 *
 * Off by default: the session-list divider's arithmetic is about a column with
 * two panes in it, and most of these tests are about that column. The tests
 * that drag the Git divider turn it on and see the third pane.
 */
let SUPPORTS_GIT = false;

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
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.1", webui: true, cwd: "/work/project" });
      }
      if (url === "/api/capabilities") {
        return response({
          supported: [
            { key: "chat", description: "chat" },
            { key: "files", description: "files" },
            ...(SUPPORTS_GIT ? [{ key: "git", description: "git" }] : []),
            { key: "terminal", description: "terminal" },
          ],
          unsupported: [],
          product: "picro Web UI",
        });
      }
      if (url.startsWith("/api/project-trust")) {
        return response({ requiresTrust: false, trusted: true, decision: null, inherited: false });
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
        return response({ id: "0123456789abcdef0123456789abcdef", cwd: "/work/project" });
      }
      if (url.startsWith("/api/terminal/")) {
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
      constructor(public readonly url: string) {}
      close() {}
    },
  );
}

/** Drag a divider from `from` to `to` along one axis, in whole steps. */
function drag(element: Element, axis: "x" | "y", from: number, to: number) {
  const start = axis === "x" ? { clientX: from, clientY: 0 } : { clientX: 0, clientY: from };
  const end = axis === "x" ? { clientX: to, clientY: 0 } : { clientX: 0, clientY: to };
  fireEvent.pointerDown(element, { ...start, button: 0, pointerId: 1 });
  fireEvent.pointerMove(element, { ...end, pointerId: 1 });
  fireEvent.pointerUp(element, { ...end, pointerId: 1 });
}

beforeEach(() => {
  install();
  SUPPORTS_GIT = false;
  window.localStorage.clear();
  window.history.replaceState(null, "", "/");
  // A window big enough for three columns: 1600x900.
  Object.defineProperty(window, "innerWidth", { value: 1600, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: 900, configurable: true });
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: false, addEventListener: () => undefined, removeEventListener: () => undefined })),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the size arithmetic", () => {
  it("gives the panes half the window until something is dragged", () => {
    expect(defaultSessionsHeight(900)).toBe(450);
    expect(defaultRightWidth(1600)).toBe(672);
  });

  it("keeps both panes of the left column on screen", () => {
    // Too small clamps up, too large leaves room for the file tree.
    expect(clampSessionsHeight(10, 900)).toBe(96);
    expect(clampSessionsHeight(5000, 900)).toBe(900 - 96);
    expect(clampSessionsHeight(300, 900)).toBe(300);
  });

  it("never lets the panel squeeze the chat out of existence", () => {
    // 1600 wide: the left column is 272, the chat keeps 384.
    expect(clampRightWidth(5000, 1600)).toBe(1600 - 272 - 384);
    expect(clampRightWidth(10, 1600)).toBe(320);
    expect(clampRightWidth(500, 1600)).toBe(500);
  });

  it("keeps the file tree's share of the column when the Git pane is dragged", () => {
    // 900 tall, a 200px session list: the Git pane is clamped so the file tree
    // between them keeps its minimum.
    expect(clampGitHeight(5000, 900, 200)).toBe(900 - 96 - 200);
    expect(clampGitHeight(10, 900, 200)).toBe(96);
    expect(clampGitHeight(200, 900, 200)).toBe(200);
    // A column too short for all three minimums gives the drag the minimum
    // rather than a negative height.
    expect(clampGitHeight(10, 200, 96)).toBe(96);
  });

  it("gives the Git pane a height of its own on a column never dragged", () => {
    expect(defaultGitHeight(900)).toBe(252);
    expect(defaultGitHeight(400)).toBe(140);
    expect(defaultGitHeight(1600)).toBe(320);
  });
});

describe("the dividers between the panes", () => {
  it("offers a drag line between the sessions and the files", async () => {
    render(<App />);
    const handle = await screen.findByRole("separator", {
      name: "Resize the session list and the file tree",
    });
    expect(handle.getAttribute("aria-orientation")).toBe("horizontal");

    // The divider starts at the middle of a 900px window and moves down 120px.
    drag(handle, "y", 450, 570);

    const sessions = screen.getByRole("region", { name: "Sessions" });
    await waitFor(() => expect((sessions as HTMLElement).style.height).toBe("570px"));
    // The file tree keeps the rest of the column.
    expect(screen.getByRole("region", { name: "Files" })).toBeTruthy();
  });

  it("offers a drag line between the chat and the right panel once it is open", async () => {
    const user = userEvent.setup();
    render(<App />);

    // Nothing on the right yet, so there is no divider to drag.
    expect(
      screen.queryByRole("separator", { name: "Resize the chat and the panel" }),
    ).toBeNull();

    await user.click(await screen.findByRole("button", { name: "README.md" }));
    const handle = await screen.findByRole("separator", {
      name: "Resize the chat and the panel",
    });
    expect(handle.getAttribute("aria-orientation")).toBe("vertical");

    // Dragging left widens the panel: the divider sits on the chat's edge.
    drag(handle, "x", 900, 840);

    const panel = screen.getByRole("complementary", { name: "Panel" });
    await waitFor(() =>
      expect((panel as HTMLElement).style.width).toBe(`${defaultRightWidth(1600) + 60}px`),
    );
  });

  it("moves the divider with the keyboard", async () => {
    const user = userEvent.setup();
    render(<App />);
    const handle = await screen.findByRole("separator", {
      name: "Resize the session list and the file tree",
    });

    handle.focus();
    await user.keyboard("{ArrowDown}");
    const sessions = screen.getByRole("region", { name: "Sessions" });
    // The step is 24 pixels from the default half of a 900px window.
    await waitFor(() => expect((sessions as HTMLElement).style.height).toBe("474px"));

    await user.keyboard("{ArrowUp}");
    await waitFor(() => expect((sessions as HTMLElement).style.height).toBe("450px"));

    // Home hands the column to the file tree, End gives it back to the list.
    await user.keyboard("{Home}");
    await waitFor(() => expect((sessions as HTMLElement).style.height).toBe("96px"));
    await user.keyboard("{End}");
    await waitFor(() => expect((sessions as HTMLElement).style.height).toBe("804px"));
  });

  it("remembers the dragged sizes across a reload", async () => {
    const first = render(<App />);
    const handle = await screen.findByRole("separator", {
      name: "Resize the session list and the file tree",
    });
    drag(handle, "y", 450, 500);
    await waitFor(() => expect(readLayout().sessionsHeight).toBe(500));
    first.unmount();

    render(<App />);
    const sessions = await screen.findByRole("region", { name: "Sessions" });
    expect((sessions as HTMLElement).style.height).toBe("500px");
  });

  it("offers a drag line between the file tree and the Git panel", async () => {
    SUPPORTS_GIT = true;
    render(<App />);
    await screen.findByRole("region", { name: "Git" });
    const handle = await screen.findByRole("separator", {
      name: "Resize the file tree and the Git panel",
    });
    expect(handle.getAttribute("aria-orientation")).toBe("horizontal");

    // The divider is the tree's bottom edge: dragging it up hands the space to
    // the Git panel, so the pane's height is what the window leaves below it.
    const gitPane = screen.getByRole("region", { name: "Git" });
    const start = defaultGitHeight(900);
    drag(handle, "y", 900 - start, 900 - (start + 40));

    await waitFor(() =>
      expect((gitPane as HTMLElement).style.height).toBe(`${start + 40}px`),
    );
    // The other two panes are untouched: this divider moves one pane only.
    expect(screen.getByRole("region", { name: "Files" })).toBeTruthy();
  });

  it("stops the Git divider where the file tree would be squeezed out", async () => {
    SUPPORTS_GIT = true;
    render(<App />);
    await screen.findByRole("region", { name: "Git" });
    const handle = await screen.findByRole("separator", {
      name: "Resize the file tree and the Git panel",
    });
    const gitPane = screen.getByRole("region", { name: "Git" });
    const sessions = screen.getByRole("region", { name: "Sessions" });
    // The session list is at its CSS default, which is the height the divider
    // has to respect even though no inline size was ever set on it.
    const sessionsHeight = defaultSessionsHeight(900);
    expect((sessions as HTMLElement).style.height).toBe("");

    // Dragged far past the end of the column: the tree keeps its 96 pixels and
    // the sessions keep the height they have, so the Git panel stops there.
    const start = defaultGitHeight(900);
    drag(handle, "y", 900 - start, 0);

    await waitFor(() =>
      expect((gitPane as HTMLElement).style.height).toBe(
        `${900 - 96 - sessionsHeight}px`,
      ),
    );
    // The session list was not dragged and did not move.
    expect((sessions as HTMLElement).style.height).toBe("");
  });

  it("moves the Git divider with the keyboard and remembers the height", async () => {
    SUPPORTS_GIT = true;
    const user = userEvent.setup();
    const first = render(<App />);
    await screen.findByRole("region", { name: "Git" });
    const handle = await screen.findByRole("separator", {
      name: "Resize the file tree and the Git panel",
    });
    const gitPane = screen.getByRole("region", { name: "Git" });

    handle.focus();
    // ArrowUp moves the line up, which grows the pane below it.
    await user.keyboard("{ArrowUp}");
    const grown = defaultGitHeight(900) + 24;
    await waitFor(() =>
      expect((gitPane as HTMLElement).style.height).toBe(`${grown}px`),
    );
    await waitFor(() => expect(readLayout().gitHeight).toBe(grown));
    first.unmount();

    render(<App />);
    const reloaded = await screen.findByRole("region", { name: "Git" });
    expect((reloaded as HTMLElement).style.height).toBe(`${grown}px`);
  });

  it("keeps a dragged pane usable when the window shrinks", async () => {
    const first = render(<App />);
    const handle = await screen.findByRole("separator", {
      name: "Resize the session list and the file tree",
    });
    drag(handle, "y", 450, 800);
    await waitFor(() => expect(readLayout().sessionsHeight).toBe(800));
    first.unmount();

    // A much shorter window: 800px of session list would leave no file tree.
    Object.defineProperty(window, "innerHeight", { value: 300, configurable: true });
    render(<App />);
    const sessions = await screen.findByRole("region", { name: "Sessions" });
    expect((sessions as HTMLElement).style.height).toBe("204px");
  });
});

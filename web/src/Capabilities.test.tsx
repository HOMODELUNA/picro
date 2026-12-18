/**
 * The capability boundary in the page.
 *
 * Two failure modes these tests rule out: an entry that exists for a feature the
 * server does not have, and a page that treats "not in this build" as a fault.
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import {
  MISSING,
  MISSING_ROUTES,
  SUPPORTED,
  isUnsupported,
  missingApiFor,
  missingRouteFor,
  supports,
} from "@/lib/capabilities";

type Control = {
  /** The server's capability answer; `null` makes the endpoint 404. */
  capabilities: unknown;
  /** Every path fetched. */
  calls: string[];
};

const CONTROL: Control = { capabilities: null, calls: [] };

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
  CONTROL.calls = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      CONTROL.calls.push(url);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.1.1", webui: true, cwd: "/work" });
      }
      if (url === "/api/capabilities") {
        if (CONTROL.capabilities === null) {
          return response({ error: "no route", code: "unknown_route" }, 404);
        }
        return response(CONTROL.capabilities);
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
      if (url.startsWith("/api/git/status")) {
        return response({ isGitRepository: false, repositoryRoot: null, files: [], additions: 0, deletions: 0 });
      }
      if (url.startsWith("/api/git/diff")) {
        return response({ supported: false });
      }
      if (url.startsWith("/api/worktrees")) {
        return response({ projectRoot: null, projectKey: null, isGit: false, isTopLevel: false, currentWorktreePath: null, worktrees: [] });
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
  CONTROL.capabilities = {
    supported: SUPPORTED.map((key) => ({ key, description: key })),
    unsupported: MISSING,
    product: "picro Web UI",
  };
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the capability list", () => {
  it("knows what this build supports", () => {
    for (const key of ["chat", "sessions", "models", "tools", "projects", "settings", "terminal"]) {
      expect(supports(key)).toBe(true);
    }
    // `files` and `git` are named by the server, not by this list: their panels
    // fetch on mount, so promising them locally would make a build without them
    // send requests for a feature it lacks.
    for (const key of ["files", "git", "mcp", "plugins", "subagents"]) {
      expect(supports(key)).toBe(false);
    }
  });

  it("maps a page URL to the capability it would need", () => {
    expect(missingRouteFor("/files")?.key).toBe("files");
    expect(missingRouteFor("/files/src/main.rs")?.key).toBe("files");
    expect(missingRouteFor("/terminal")).toBeNull();
    expect(missingRouteFor("/settings/mcp")?.key).toBe("mcp");
    // A chat URL and an unknown one belong to no missing capability.
    expect(missingRouteFor("/")).toBeNull();
    expect(missingRouteFor("/sessions/abc")).toBeNull();
    expect(missingRouteFor("/nope")).toBeNull();
  });

  it("matches an API path on whole segments", () => {
    expect(missingApiFor("/api/files/a.txt")?.key).toBe("files");
    expect(missingApiFor("/api/git/status")?.key).toBe("git");
    expect(missingApiFor("/api/filesystem")).toBeNull();
    expect(missingApiFor("/api/sessions")).toBeNull();
  });

  it("tells a missing feature from a broken request", () => {
    expect(isUnsupported({ status: 501 })).toBe(true);
    expect(isUnsupported({ status: 500, code: "unsupported" })).toBe(true);
    expect(isUnsupported({ status: 500 })).toBe(false);
    expect(isUnsupported({ status: 404, code: "unknown_route" })).toBe(false);
  });

  it("has a route for every missing capability a panel would own", () => {
    // A capability with no route has no URL to explain, which is fine; the
    // reverse — a route for a capability not in the list — is a typo.
    for (const key of Object.keys(MISSING_ROUTES)) {
      expect(MISSING.some((capability) => capability.key === key)).toBe(true);
    }
  });
});

describe("a URL for a missing feature", () => {
  it("explains it instead of rendering the chat", async () => {
    window.history.replaceState(null, "", "/git");
    render(<App />);

    expect(await screen.findByText(/Git integration is not available yet/)).toBeTruthy();
    expect(screen.getByText(/not broken/)).toBeTruthy();
    // The chat view never mounted, so no session was opened.
    expect(CONTROL.calls.some((call) => call.includes("/api/agent/new"))).toBe(false);
  });

  it("returns to the chat from the button", async () => {
    window.history.replaceState(null, "", "/git");
    const user = userEvent.setup();
    render(<App />);

    await screen.findByText(/Git integration is not available yet/);
    await user.click(screen.getByRole("button", { name: "Back to the chat" }));

    await waitFor(() => expect(window.location.pathname).toBe("/"));
    expect(await screen.findByLabelText("Message")).toBeTruthy();
  });

  it("says a mistyped URL is a missing page, not a missing feature", async () => {
    window.history.replaceState(null, "", "/nonsense");
    render(<App />);

    expect(await screen.findByText("Page not found")).toBeTruthy();
    expect(screen.getByText(/\/nonsense/)).toBeTruthy();
    // It does not claim a feature is unimplemented.
    expect(screen.queryByText(/not available yet/)).toBeNull();
  });
});

describe("the server's capability list", () => {
  it("is what the page gates on once it arrives", async () => {
    // The server says it lacks Git but has everything else.
    CONTROL.capabilities = {
      supported: SUPPORTED.map((key) => ({ key, description: key })),
      unsupported: MISSING.filter((capability) => capability.key === "git"),
      product: "picro test build",
    };
    window.history.replaceState(null, "", "/git");
    render(<App />);

    // The page named by the URL is explained using the server's own list.
    expect(await screen.findByText(/Git integration is not available yet/)).toBeTruthy();
  });

  it("falls back to the local list when an older server has no endpoint", async () => {
    CONTROL.capabilities = null;
    window.history.replaceState(null, "", "/git");
    render(<App />);

    // Still explained, from the list the page was built against.
    expect(await screen.findByText(/Git integration is not available yet/)).toBeTruthy();
  });
});

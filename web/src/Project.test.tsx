/**
 * The project bar: the folder and its trust decision.
 *
 * The rule these tests protect is that trust is never granted by looking: reading
 * the status, typing a path, or reloading the page must all leave an untrusted
 * project untrusted. Only an explicit click records a decision.
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { folderLabel } from "@/components/ProjectBar";

type TrustState = {
  requiresTrust: boolean;
  trusted: boolean;
  decision: boolean | null;
  inherited: boolean;
};

type Control = {
  /** What the server reports for the current folder. */
  trust: TrustState;
  /** Every POST the page made to the trust route. */
  decisions: Array<{ cwd: string; trusted: boolean }>;
  /** Refuse the next decision with this message. */
  refuse: string | null;
  /** Refuse the next directory check. */
  badCwd: string | null;
  reads: number;
};

const CONTROL: Control = {
  trust: { requiresTrust: false, trusted: true, decision: null, inherited: false },
  decisions: [],
  refuse: null,
  badCwd: null,
  reads: 0,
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
  CONTROL.decisions = [];
  CONTROL.refuse = null;
  CONTROL.badCwd = null;
  CONTROL.reads = 0;
  CONTROL.trust = { requiresTrust: false, trusted: true, decision: null, inherited: false };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.2.1", webui: true, cwd: "/work/project" });
      }
      if (url.startsWith("/api/project-trust")) {
        if (init?.method === "POST") {
          const body = JSON.parse(String(init.body)) as { cwd: string; trusted: boolean };
          if (CONTROL.refuse) {
            const message = CONTROL.refuse;
            CONTROL.refuse = null;
            return response({ error: message, code: "trust_not_required" }, 409);
          }
          CONTROL.decisions.push(body);
          CONTROL.trust = {
            requiresTrust: CONTROL.trust.requiresTrust,
            trusted: body.trusted,
            decision: body.trusted,
            inherited: false,
          };
          return response(CONTROL.trust);
        }
        CONTROL.reads += 1;
        return response(CONTROL.trust);
      }
      if (url === "/api/cwd/validate") {
        const body = JSON.parse(String(init?.body)) as { cwd: string };
        if (CONTROL.badCwd) {
          const message = CONTROL.badCwd;
          CONTROL.badCwd = null;
          return response({ error: message, code: "cwd_missing" }, 400);
        }
        return response({ cwd: body.cwd, requested: body.cwd });
      }
      if (url === "/api/models") {
        return response({
          models: { "faux:faux-1": "Faux One" },
          modelList: [
            {
              provider: "faux",
              providerName: "faux",
              id: "faux-1",
              name: "Faux One",
              reasoning: true,
              input: ["text"],
              contextWindow: 128000,
              maxTokens: 16384,
            },
          ],
          defaultModel: { provider: "faux", modelId: "faux-1" },
          defaultThinkingLevel: "off",
          thinkingLevels: { "faux:faux-1": ["off", "high"] },
          isScoped: false,
        });
      }
      if (url === "/api/tools/settings") {
        return response({ tools: ["read"], available: ["read"] });
      }
      if (url === "/api/sessions") {
        return response({ sessions: [], broken: [], runningSessionIds: [], sessionListVersion: "v" });
      }
      if (url.endsWith("/lease")) {
        return response({ success: true, running: false });
      }
      if (url.startsWith("/api/agent/session-1") && init?.method === "POST") {
        return response({ success: true, data: null });
      }
      if (url.startsWith("/api/agent/session-1")) {
        return response({ running: false, state: {} });
      }
      if (url.startsWith("/api/sessions/")) {
        return response({
          info: {},
          context: { messages: [], entryIds: [], oldestEntryId: null, hasMore: false },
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
      constructor(public readonly url: string) {}
      close() {}
    },
  );
}

beforeEach(() => {
  install();
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("folderLabel", () => {
  it("uses the last path component", () => {
    expect(folderLabel("/mnt/raid/src/picro")).toBe("picro");
    expect(folderLabel("/")).toBe("/");
  });
});

describe("the project bar", () => {
  it("shows the folder a session will start in", async () => {
    render(<App />);
    const path = await screen.findByTitle("/work/project");
    expect(path.textContent).toContain("project");
  });

  it("says a folder with nothing to protect needs no trust", async () => {
    render(<App />);
    expect(await screen.findByText("no resources")).toBeTruthy();
    // Reading the status is the page's own doing, not a decision.
    expect(CONTROL.decisions).toEqual([]);
  });

  it("reports an untrusted project without trusting it", async () => {
    CONTROL.trust = { requiresTrust: true, trusted: false, decision: null, inherited: false };
    render(<App />);

    expect(await screen.findByText("untrusted")).toBeTruthy();
    expect(
      screen.getByText(/will not load until you allow it/),
    ).toBeTruthy();
    // Opening the page and reading the status recorded nothing.
    expect(CONTROL.decisions).toEqual([]);
    expect(CONTROL.reads).toBeGreaterThan(0);
  });

  it("trusts only when the button is pressed", async () => {
    CONTROL.trust = { requiresTrust: true, trusted: false, decision: null, inherited: false };
    const user = userEvent.setup();
    render(<App />);

    const allow = await screen.findByRole("button", { name: "Trust this project" });
    await user.click(allow);

    await waitFor(() => expect(CONTROL.decisions).toEqual([{ cwd: "/work/project", trusted: true }]));
    expect(await screen.findByText("trusted")).toBeTruthy();
    // The prompt disappears once the decision is recorded.
    expect(screen.queryByRole("button", { name: "Trust this project" })).toBeNull();
  });

  it("lets a trust decision be revoked", async () => {
    CONTROL.trust = { requiresTrust: true, trusted: true, decision: true, inherited: false };
    const user = userEvent.setup();
    render(<App />);

    expect(await screen.findByText("trusted")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Revoke trust" }));

    await waitFor(() =>
      expect(CONTROL.decisions).toEqual([{ cwd: "/work/project", trusted: false }]),
    );
    expect(await screen.findByText("untrusted")).toBeTruthy();
  });

  it("shows a rejected decision instead of pretending it applied", async () => {
    CONTROL.trust = { requiresTrust: true, trusted: false, decision: null, inherited: false };
    const user = userEvent.setup();
    render(<App />);

    CONTROL.refuse = "this project has no resources that require trust";
    await user.click(await screen.findByRole("button", { name: "Trust this project" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("no resources that require trust");
    // The folder is still untrusted, because the decision did not apply.
    expect(screen.getByText("untrusted")).toBeTruthy();
  });

  it("validates a typed folder and adopts the resolved path", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByTitle("/work/project"));
    const input = await screen.findByLabelText("Project folder");
    await user.clear(input);
    await user.type(input, "/work/other{Enter}");

    await waitFor(() => expect(screen.getByTitle("/work/other")).toBeTruthy());
    // The status was re-read for the new folder.
    expect(CONTROL.reads).toBeGreaterThan(1);
  });

  it("refuses a folder that does not exist and keeps the old one", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByTitle("/work/project"));
    const input = await screen.findByLabelText("Project folder");
    await user.clear(input);
    CONTROL.badCwd = "working directory does not exist: /work/gone";
    await user.type(input, "/work/gone{Enter}");

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("does not exist");
    // The previous folder is still the one a session would use.
    expect(screen.getByTitle("/work/project")).toBeTruthy();
  });

  it("says when an inherited decision comes from a parent folder", async () => {
    CONTROL.trust = {
      requiresTrust: true,
      trusted: true,
      decision: true,
      inherited: true,
    };
    render(<App />);
    expect(await screen.findByText(/comes from/)).toBeTruthy();
  });
});

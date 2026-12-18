/**
 * The settings bar: model, thinking level, and tools.
 *
 * Each control has two jobs — show what the session will actually send, and make
 * a change that applies to the next turn. The failure paths matter as much as the
 * happy ones: a rejected switch has to say why, not silently keep the old value.
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import { modelKey } from "@/hooks/useSessionSettings";
import type { AgentWireEvent } from "@/api/types";

type State = {
  commands: Array<Record<string, unknown>>;
  models: unknown;
  tools: unknown;
  /** Refuse the next command with this message. */
  refuse: string | null;
  /** The session's state, which `get_state` answers with. */
  sessionState: { model?: { provider: string; id: string }; thinkingLevel?: string };
  emit: (event: AgentWireEvent) => void;
  subscribed: () => boolean;
};

const STATE: State = {
  commands: [],
  models: null,
  tools: null,
  refuse: null,
  sessionState: {},
  emit: () => undefined,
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

const MODELS = {
  models: { "faux:faux-1": "Faux One", "other:big-1": "Big One" },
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
    {
      provider: "other",
      providerName: "other",
      id: "big-1",
      name: "Big One",
      reasoning: false,
      input: ["text"],
      contextWindow: 200000,
      maxTokens: 8192,
    },
  ],
  defaultModel: { provider: "faux", modelId: "faux-1" },
  defaultThinkingLevel: "medium",
  thinkingLevels: {
    "faux:faux-1": ["off", "low", "medium", "high"],
    "other:big-1": ["off"],
  },
  isScoped: false,
};

function install() {
  STATE.commands = [];
  STATE.refuse = null;
  STATE.sessionState = {};
  let listener: ((event: MessageEvent<string>) => void) | null = null;

  STATE.subscribed = () => listener !== null;
  STATE.emit = (event) =>
    listener?.({ data: JSON.stringify(event) } as MessageEvent<string>);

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
        return response(MODELS);
      }
      if (url === "/api/tools/settings") {
        return response({ tools: ["read", "bash"], available: ["read", "bash", "edit", "write"] });
      }
      if (url === "/api/sessions") {
        return response({ sessions: [], broken: [], runningSessionIds: [], sessionListVersion: "v1" });
      }
      if (url === "/api/sessions/session-1") {
        return response({
          info: { id: "session-1" },
          context: { messages: [], entryIds: [], oldestEntryId: null, hasMore: false },
          leafId: null,
        });
      }
      if (url === "/api/agent/new") {
        return response({
          success: true,
          sessionId: "session-1",
          model: { provider: "faux", id: "faux-1" },
          thinkingLevel: "medium",
          data: null,
        });
      }
      if (url.endsWith("/lease")) {
        return response({ success: true, running: false });
      }
      if (url === "/api/agent/session-1" && init?.method === "POST") {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        STATE.commands.push(body);
        if (STATE.refuse) {
          const message = STATE.refuse;
          STATE.refuse = null;
          return response({ error: message, code: "request_failed" }, 400);
        }
        if (body.type === "get_state") {
          return response({
            success: true,
            data: {
              model: STATE.sessionState.model ?? { provider: "faux", id: "faux-1" },
              thinkingLevel: STATE.sessionState.thinkingLevel ?? "medium",
            },
          });
        }
        if (body.type === "set_thinking_level") {
          return response({ success: true, data: { level: body.level } });
        }
        return response({ success: true, data: null });
      }
      if (url === "/api/agent/session-1" && !init?.method) {
        return response({ running: false, state: { model: { provider: "faux", id: "faux-1" } } });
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
      constructor(public readonly url: string) {
        listener = (message) => this.onmessage?.(message);
      }
      close() {
        listener = null;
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

describe("modelKey", () => {
  it("joins provider and id the way the server keys its maps", () => {
    expect(modelKey({ provider: "faux", modelId: "faux-1" })).toBe("faux:faux-1");
  });
});

describe("the settings bar", () => {
  it("lists the models grouped by provider and shows the session's model", async () => {
    STATE.sessionState = { model: { provider: "faux", id: "faux-1" }, thinkingLevel: "medium" };
    render(<App />);

    const select = (await screen.findByLabelText("Model")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("faux:faux-1"));

    expect(screen.getByRole("option", { name: "Faux One" })).toBeTruthy();
    expect(screen.getByRole("option", { name: "Big One" })).toBeTruthy();
    expect(screen.getByRole("group", { name: "faux" })).toBeTruthy();
  });

  it("switches the model and keeps showing the new one", async () => {
    const user = userEvent.setup();
    render(<App />);

    const select = (await screen.findByLabelText("Model")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("faux:faux-1"));

    await user.selectOptions(select, "other:big-1");

    await waitFor(() => {
      expect(STATE.commands.some((command) => command.type === "set_model")).toBe(true);
    });
    const sent = STATE.commands.find((command) => command.type === "set_model");
    expect(sent).toMatchObject({ provider: "other", modelId: "big-1" });
    await waitFor(() => expect(select.value).toBe("other:big-1"));
  });

  it("offers only the thinking levels the current model accepts", async () => {
    STATE.sessionState = { model: { provider: "other", id: "big-1" }, thinkingLevel: "off" };
    render(<App />);

    const select = (await screen.findByLabelText("Thinking")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("off"));

    // `other:big-1` reports only `off`, so no other level is offered.
    const options = Array.from(select.options).map((option) => option.value);
    expect(options).toEqual(["off"]);
  });

  it("changes the thinking level and shows what the server applied", async () => {
    const user = userEvent.setup();
    render(<App />);

    const select = (await screen.findByLabelText("Thinking")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("medium"));

    await user.selectOptions(select, "high");

    await waitFor(() => {
      const sent = STATE.commands.find((command) => command.type === "set_thinking_level");
      expect(sent).toMatchObject({ level: "high" });
    });
    await waitFor(() => expect(select.value).toBe("high"));
  });

  it("reports a rejected model switch instead of pretending it worked", async () => {
    const user = userEvent.setup();
    render(<App />);

    const select = (await screen.findByLabelText("Model")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("faux:faux-1"));

    STATE.refuse = "no credentials for provider other";
    await user.selectOptions(select, "other:big-1");

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("no credentials");
    // The old model stays selected, because the switch did not happen.
    expect(select.value).toBe("faux:faux-1");
  });

  it("shows the tool selection and toggles a tool", async () => {
    const user = userEvent.setup();
    render(<App />);

    const toggle = await screen.findByRole("button", { name: /Tools/ });
    // The selection arrives with the first `GET /api/tools/settings`.
    await waitFor(() => expect(toggle.textContent).toContain("2"));

    await user.click(toggle);
    const edit = await screen.findByRole("checkbox", { name: "edit" });
    expect((edit as HTMLInputElement).checked).toBe(false);

    await user.click(edit);

    await waitFor(() => {
      const sent = STATE.commands.find((command) => command.type === "set_tools");
      expect(sent).toMatchObject({ toolNames: ["read", "bash", "edit"] });
    });
  });

  it("unchecks a tool that was on, keeping the rest", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: /Tools/ }));
    await user.click(await screen.findByRole("checkbox", { name: "bash" }));

    await waitFor(() => {
      const sent = STATE.commands.find((command) => command.type === "set_tools");
      expect(sent).toMatchObject({ toolNames: ["read"] });
    });
  });

  it("reports a rejected tool change", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: /Tools/ }));
    STATE.refuse = "at least one tool must stay enabled";
    await user.click(await screen.findByRole("checkbox", { name: "read" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("at least one tool");
  });

  it("marks a model-scoped server so the short list is explained", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url === "/healthz") {
          return response({ status: "ok", version: "0.1.1", webui: true, cwd: "/work" });
        }
        if (url === "/api/models") {
          return response({ ...MODELS, isScoped: true });
        }
        if (url === "/api/tools/settings") {
          return response({ tools: ["read"], available: ["read"] });
        }
        if (url === "/api/sessions") {
          return response({ sessions: [], broken: [], runningSessionIds: [], sessionListVersion: "v" });
        }
        if (url === "/api/sessions/session-1") {
          return response({
            info: { id: "session-1" },
            context: { messages: [], entryIds: [], oldestEntryId: null, hasMore: false },
            leafId: null,
          });
        }
        if (url.endsWith("/lease")) {
          return response({ success: true, running: false });
        }
        if (url === "/api/agent/session-1") {
          return response({ running: false, state: {} });
        }
        return response({ success: true, data: null });
      }),
    );
    render(<App />);
    expect(await screen.findByText("scoped models")).toBeTruthy();
  });
});

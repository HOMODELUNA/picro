/**
 * The page's behaviour, driven the way a user drives it.
 *
 * `fetch` and `EventSource` are stubbed so the test controls both halves of the
 * protocol: it can answer a command with an error, or push an event as the server
 * would. That makes the assertions about behaviour — what the user sees after
 * sending a message — rather than about the DOM structure.
 */

import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import type { AgentWireEvent } from "@/api/types";

/** A server stand-in that records requests and lets a test push events. */
type FakeServer = {
  /** Every fetch the page made. */
  calls: Array<{ url: string; init?: RequestInit }>;
  /** Push an event to the open stream. */
  emit: (event: AgentWireEvent) => void;
  /** Answer the next command with a failure. */
  failNextCommand: (message: string, status?: number) => void;
  /** Report a dropped event stream, as the browser does. */
  fail: () => void;
  /** Open streams so far, and how many were closed. */
  streams: number;
  closedStreams: number;
  /** Messages a stored session answers with, which is what a reload renders. */
  sessionMessages: unknown[];
  /** What `GET /api/agent/:id` answers with as the state. */
  state: Record<string, unknown>;
};

const DEFAULT_STATE: Record<string, unknown> = {
  model: { provider: "faux", id: "faux-1" },
  thinkingLevel: "off",
  sessionId: "session-1",
};

const SERVER: FakeServer = {
  calls: [],
  emit: () => undefined,
  failNextCommand: () => undefined,
  fail: () => undefined,
  streams: 0,
  closedStreams: 0,
  sessionMessages: [],
  state: DEFAULT_STATE,
};

function installServer() {
  SERVER.calls = [];
  SERVER.streams = 0;
  SERVER.closedStreams = 0;
  SERVER.sessionMessages = [];
  SERVER.state = DEFAULT_STATE;

  let listener: ((event: MessageEvent<string>) => void) | null = null;
  let reportError: ((event: Event) => void) | null = null;
  let failure: { message: string; status: number } | null = null;

  SERVER.emit = (event) => {
    act(() => {
      listener?.({ data: JSON.stringify(event) } as MessageEvent<string>);
    });
  };
  SERVER.failNextCommand = (message, status = 400) => {
    failure = { message, status };
  };
  SERVER.fail = () => {
    // Called from a test, which is outside React's batching: `act` makes the
    // resulting state update visible before the next assertion.
    act(() => {
      reportError?.({} as Event);
    });
  };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      SERVER.calls.push({ url, init });

      if (url === "/healthz") {
        return json({ status: "ok", version: "0.2.1", webui: true, cwd: "/work" });
      }
      if (url.startsWith("/api/project-trust")) {
        return json({ requiresTrust: false, trusted: true, decision: null, inherited: false });
      }
      if (url === "/api/models") {
        return json({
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
        return json({ tools: ["read", "bash", "edit", "write"], available: ["read", "bash", "edit", "write"] });
      }
      if (url.startsWith("/api/git/status")) {
        return json({ isGitRepository: false, repositoryRoot: null, files: [], additions: 0, deletions: 0 });
      }
      if (url.startsWith("/api/git/diff")) {
        return json({ supported: false });
      }
      if (url.startsWith("/api/worktrees")) {
        return json({ projectRoot: null, projectKey: null, isGit: false, isTopLevel: false, currentWorktreePath: null, worktrees: [] });
      }
      if (url === "/api/sessions") {
        return json({
          sessions: [],
          broken: [],
          runningSessionIds: [],
          sessionListVersion: "v1",
        });
      }
      if (url.startsWith("/api/sessions/") && !url.includes("/context")) {
        return json({
          info: { id: "session-1", cwd: "/work", name: null, modified: "", messageCount: 0, firstMessage: null },
          context: { messages: SERVER.sessionMessages, entryIds: [], oldestEntryId: null, hasMore: false },
          leafId: null,
        });
      }
      if (url === "/api/agent/new") {
        return json({ success: true, sessionId: "session-1", model: { provider: "faux", id: "faux-1" }, thinkingLevel: "off", data: null });
      }
      if (url === "/api/agent/session-1" && !init?.method) {
        return json({ running: true, state: SERVER.state });
      }
      if (url === "/api/agent/session-1" && init?.method === "POST") {
        if (failure) {
          const { message, status } = failure;
          failure = null;
          return json({ error: message, code: "prompt_rejected" }, status);
        }
        const body = JSON.parse(String(init.body ?? "{}")) as { type?: string };
        if (body.type === "get_commands") {
          return json({
            success: true,
            data: {
              commands: [
                { name: "greet", description: "say hi", source: "prompt" },
                { name: "skill:pdf-tools", description: "read a pdf", source: "skill" },
              ],
            },
          });
        }
        if (body.type === "bash") {
          return json({ success: true, data: { output: "", exitCode: 0, cancelled: false } });
        }
        if (body.type === "compact") {
          return json({ success: true, data: { summary: "ok" } });
        }
        if (body.type === "set_session_name") {
          return json({ success: true, data: null });
        }
        return json({ success: true, data: null });
      }
      return json({ error: "unexpected request" }, 500);
    }),
  );

  // `EventSource` has no JSDOM implementation; this stand-in exposes the same
  // surface the client uses.
  class FakeEventSource {
    onmessage: ((message: MessageEvent<string>) => void) | null = null;
    onerror: ((event: Event) => void) | null = null;
    closed = false;

    constructor(public readonly url: string) {
      SERVER.streams += 1;
      listener = (message) => this.onmessage?.(message);
      reportError = (event) => this.onerror?.(event);
    }

    close() {
      this.closed = true;
      SERVER.closedStreams += 1;
      listener = null;
      reportError = null;
    }
  }
  vi.stubGlobal("EventSource", FakeEventSource);
}

/** The commands the page posted to the session, by type. */
function sentCommands(): Array<Record<string, unknown>> {
  return SERVER.calls
    .filter((call) => call.url === "/api/agent/session-1" && call.init?.method === "POST")
    .map((call) => JSON.parse(String(call.init?.body ?? "{}")) as Record<string, unknown>);
}

function json(body: unknown, status = 200) {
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
  installServer();
  window.history.replaceState(null, "", "/");
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("the chat page", () => {
  it("shows the working directory it will use once the server answers", async () => {
    render(<App />);
    // The project bar names the folder, and the footer repeats its full path.
    const path = await screen.findByTitle("/work");
    expect(path.textContent).toContain("work");
  });

  it("opens a session and streams a reply into the transcript", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "hello{Enter}");

    // The message appears at once, before any reply has streamed.
    expect(await screen.findByText("hello")).toBeTruthy();
    await waitFor(() => {
      expect(
        SERVER.calls.some(
          (call) => call.url === "/api/agent/session-1" && call.init?.method === "POST",
        ),
      ).toBe(true);
    });

    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "message_start",
      message: { role: "assistant", content: [], stopReason: "pending" },
    });
    SERVER.emit({
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "Hi " },
    });
    SERVER.emit({
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "there" },
    });

    // A streaming reply renders while it arrives, without waiting for the end.
    expect(await screen.findByText("Hi there")).toBeTruthy();

    SERVER.emit({
      type: "message_end",
      message: {
        role: "assistant",
        content: [{ type: "text", text: "Hi there" }],
        stopReason: "stop",
      },
    });
    SERVER.emit({ type: "agent_settled", aborted: false });

    expect(await screen.findByText("Hi there")).toBeTruthy();
    expect(screen.getByText("idle")).toBeTruthy();
  });

  it("shows the user's own message once, even after the server echoes it", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "only once{Enter}");

    // The page appends the message as it is sent, so the composer responds at
    // once; the server then announces the same message on the stream.
    expect(screen.getAllByText("only once").length).toBe(1);
    SERVER.emit({ type: "message_start", message: { role: "user", content: "only once" } });
    SERVER.emit({ type: "message_end", message: { role: "user", content: "only once" } });

    await waitFor(() => expect(screen.getAllByText("only once").length).toBe(1));
    expect(document.querySelectorAll(".entry-user").length).toBe(1);
  });

  it("puts the session id in the URL so a refresh reopens it", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "hello{Enter}");

    await waitFor(() => {
      expect(window.location.pathname).toBe("/sessions/session-1");
    });
  });

  it("reopens the session named in the URL instead of creating one", async () => {
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    await screen.findByLabelText("Message");
    await waitFor(() => {
      expect(SERVER.streams).toBe(1);
    });
    // No `POST /api/agent/new`: the id was already known.
    expect(SERVER.calls.some((call) => call.url === "/api/agent/new")).toBe(false);
  });

  it("asks for the server's commands once, not again when a turn starts", async () => {
    // The `/` menu's list is a property of the session, and the server answers
    // it mid-turn too. Re-asking when a turn starts was a request whose refusal
    // the browser logged as a failed HTTP call.
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await waitFor(() =>
      expect(sentCommands().some((body) => body.type === "get_commands")).toBe(true),
    );
    const before = sentCommands().filter((body) => body.type === "get_commands").length;

    await user.type(composer, "hello{Enter}");
    SERVER.emit({ type: "agent_start" });
    await waitFor(() => expect(sentCommands().some((body) => body.type === "prompt")).toBe(true));

    // Still one request: a running turn does not re-ask for the same list.
    expect(sentCommands().filter((body) => body.type === "get_commands").length).toBe(before);
  });

  it("sends /compact as a compact command, not as a message to the model", async () => {
    const user = userEvent.setup();
    // A session already exists, so the command has something to compact.
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "/compact focus on the parser{Enter}");

    await waitFor(() =>
      expect(sentCommands().some((body) => body.type === "compact")).toBe(true),
    );
    const compact = sentCommands().find((body) => body.type === "compact");
    expect(compact?.customInstructions).toBe("focus on the parser");
    // Nothing went to the model: a command is not a prompt.
    expect(sentCommands().some((body) => body.type === "prompt")).toBe(false);
    expect(document.querySelectorAll(".entry-user").length).toBe(0);
  });

  it("runs a !command as a shell command and shows its output", async () => {
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "!echo hello{Enter}");

    await waitFor(() => expect(sentCommands().some((body) => body.type === "bash")).toBe(true));
    const bash = sentCommands().find((body) => body.type === "bash");
    expect(bash?.command).toBe("echo hello");
    // A single `!` puts the output in the model's context; `!!` does not.
    expect(bash?.excludeFromContext).toBe(false);

    SERVER.emit({ type: "bash_output", command: "echo hello", output: "hello\n", exitCode: 0 });
    await waitFor(() => expect(screen.getByText("hello")).toBeTruthy());
    expect(document.querySelector(".entry-bash")?.textContent).toContain("$ echo hello");

    // Two bangs are the same run without the context.
    await user.type(composer, "!!git status{Enter}");
    await waitFor(() => expect(sentCommands().filter((body) => body.type === "bash").length).toBe(2));
    expect(sentCommands().filter((body) => body.type === "bash")[1].excludeFromContext).toBe(true);
  });

  it("shows the command menu for a slash and completes with Tab", async () => {
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "/");

    // The built-ins are there, and so are the server's templates and skills.
    expect(await screen.findByRole("listbox", { name: "Commands" })).toBeTruthy();
    expect(screen.getByRole("option", { name: /\/compact/ })).toBeTruthy();
    expect(await screen.findByRole("option", { name: /\/greet/ })).toBeTruthy();
    expect(screen.getByRole("option", { name: /\/skill:pdf-tools/ })).toBeTruthy();

    // Tab completes the highlighted command into the draft.
    await user.type(composer, "co");
    expect(screen.queryByRole("option", { name: /\/greet/ })).toBeNull();
    await user.keyboard("{Tab}");
    expect((composer as HTMLTextAreaElement).value).toBe("/compact ");
    // The menu closes once the arguments begin.
    expect(screen.queryByRole("listbox", { name: "Commands" })).toBeNull();
  });

  it("sends a skill command as a message the server can expand", async () => {
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "/skill:pdf-tools extract page 2{Enter}");

    await waitFor(() => expect(sentCommands().some((body) => body.type === "prompt")).toBe(true));
    const prompt = sentCommands().find((body) => body.type === "prompt");
    expect(prompt?.message).toBe("/skill:pdf-tools extract page 2");
  });

  it("says a command the Web UI cannot run instead of sending it", async () => {
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "/fork{Enter}");

    const banner = await screen.findByRole("alert");
    expect(banner.textContent).toContain("/fork");
    expect(sentCommands().some((body) => body.type === "prompt")).toBe(false);
  });

  it("names the session from /name", async () => {
    const user = userEvent.setup();
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "/name Docs pass{Enter}");

    await waitFor(() =>
      expect(sentCommands().some((body) => body.type === "set_session_name")).toBe(true),
    );
    expect(sentCommands().find((body) => body.type === "set_session_name")?.name).toBe("Docs pass");
  });

  it("shows the context gauge beside the working path", async () => {
    // The session's usage is the server's answer to `get_state`.
    window.history.replaceState(null, "", "/sessions/session-1");
    SERVER.state = {
      model: { provider: "faux", id: "faux-1", contextWindow: 128000 },
      thinkingLevel: "off",
      sessionId: "session-1",
      contextUsage: { tokens: 32000, contextWindow: 128000, percent: 25 },
    };
    render(<App />);

    const gauge = await screen.findByLabelText("Context usage");
    expect(gauge.textContent).toContain("25% / 128k");
    expect(gauge.getAttribute("title")).toBe("32k / 128k tokens (25.0%)");
  });

  it("shows the reason a rejected prompt was refused", async () => {
    const user = userEvent.setup();
    render(<App />);

    SERVER.failNextCommand("the agent is running; pass streamingBehavior to queue the message");
    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "hello{Enter}");

    const banner = await screen.findByRole("alert");
    expect(banner.textContent).toContain("the agent is running");
  });

  it("offers a stop button only while a turn runs, and aborts on click", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "long task{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    // Nothing to stop until the run starts.
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();

    SERVER.emit({ type: "agent_start" });
    const stop = await screen.findByRole("button", { name: "Stop" });
    await user.click(stop);

    await waitFor(() => {
      const commands = SERVER.calls.filter(
        (call) => call.url === "/api/agent/session-1" && call.init?.method === "POST",
      );
      expect(commands.some((call) => String(call.init?.body).includes('"abort"'))).toBe(true);
    });
  });

  it("renders a tool call as a card that reports its outcome", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "read a file{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "read",
      args: { path: "src/main.rs" },
    });

    expect(await screen.findByText("read")).toBeTruthy();
    expect(screen.getByText("src/main.rs")).toBeTruthy();
    // The card shows its own state, which repeats the word the header uses.
    expect(document.querySelector(".tool-card.tool-running")).toBeTruthy();

    SERVER.emit({
      type: "tool_execution_end",
      toolCallId: "c1",
      toolName: "read",
      result: { content: [{ type: "text", text: "fn main() {}" }] },
      isError: false,
      durationMs: 7,
    });

    expect(await screen.findByText("fn main() {}")).toBeTruthy();
    expect(screen.getByText("7 ms")).toBeTruthy();
  });

  it("expands a multi-line command from the command itself", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "build it{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    // A command that is several lines: the header shows only its first line, and
    // that short form is itself the control — no separate button on its own row.
    const command = "for f in src/*.rs; do\n  echo $f\ndone";
    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
      args: { command },
    });

    const summary = await waitFor(() => {
      const node = document.querySelector(".tool-summary-open") as HTMLElement;
      if (!node) throw new Error("no command summary yet");
      return node;
    });
    expect(summary.textContent).toBe("for f in src/*.rs; do …");
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    // Nothing of the command's later lines is on screen yet.
    expect(screen.queryByText(/echo \$f/)).toBeNull();
    // No button of its own on a separate row: the command is the only control
    // for the command, beside the one that toggles the output.
    const buttons = [...document.querySelectorAll(".tool-card button")];
    expect(buttons.map((button) => button.className)).toEqual([
      "tool-toggle",
      "tool-summary tool-summary-open",
    ]);

    await user.click(summary);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(summary.textContent).toBe(command);

    await user.click(summary);
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(summary.textContent).toBe("for f in src/*.rs; do …");
  });

  it("offers a one-line command that runs past the header line to expand", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "grep it{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    // One line, but longer than the header has room for: the header cuts it and
    // the card offers the whole command, the same as for a multi-line one.
    const command = `grep -n ${'"x"'.repeat(80)} src/main.rs`;
    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
      args: { command },
    });

    const summary = await waitFor(() => {
      const node = document.querySelector(".tool-summary-open") as HTMLElement;
      if (!node) throw new Error("no summary yet");
      return node;
    });
    expect(summary.textContent?.endsWith("…")).toBe(true);
    expect(summary.textContent).not.toBe(command);
    // The whole command is one hover away even before it is opened.
    expect(summary.getAttribute("title")).toBe(command);

    await user.click(summary);
    expect(summary.textContent).toBe(command);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
  });

  it("does not offer a command disclosure for a one-line command", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "list it{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
      args: { command: "ls -la" },
    });

    expect(await screen.findByText("ls -la")).toBeTruthy();
    // The header already shows all of it, so there is nothing to disclose: it is
    // plain text, not a control.
    expect(document.querySelector(".tool-summary-open")).toBeNull();
    expect(document.querySelector(".tool-summary")?.tagName).toBe("SPAN");
  });

  it("shows tool output as plain text instead of rendering markdown", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "run something{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    // What a command prints is not a document: asterisks, pipes and hashes are
    // the text the user is reading, not emphasis, tables and headings.
    const output = "# not a heading\n\n**not bold** and | a | b |\n  indented line";
    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
      args: { command: "make" },
    });
    SERVER.emit({
      type: "tool_execution_end",
      toolCallId: "c1",
      toolName: "bash",
      result: { content: [{ type: "text", text: output }] },
      isError: false,
      durationMs: 9,
    });

    const card = document.querySelector(".tool-card");
    expect(card).toBeTruthy();
    const rendered = await waitFor(() => {
      const node = card?.querySelector(".tool-output");
      expect(node).toBeTruthy();
      return node as HTMLElement;
    });

    // The text is verbatim, and nothing in it became markup.
    expect(rendered.tagName).toBe("PRE");
    expect(rendered.textContent).toBe(output);
    expect(card?.querySelector("h1")).toBeNull();
    expect(card?.querySelector("strong")).toBeNull();
    expect(card?.querySelector("table")).toBeNull();
  });

  it("renders a reopened session's tool cards where the reply made them", async () => {
    // A stored transcript has no live tool events: the call is in the assistant
    // message and the result is its own `toolResult` message. Reopening the
    // session must still show the cards inside the reply, in order, with their
    // outcomes — not as a separate pile under the transcript.
    SERVER.sessionMessages = [
      {
        role: "assistant",
        content: [
          { type: "thinking", thinking: "why" },
          { type: "text", text: "Before the call." },
          { type: "toolCall", id: "t1", name: "read", arguments: { path: "Cargo.toml" } },
        ],
        stopReason: "toolUse",
      },
      {
        role: "toolResult",
        toolCallId: "t1",
        toolName: "read",
        content: [{ type: "text", text: "the cargo manifest" }],
        isError: false,
      },
      {
        role: "assistant",
        content: [{ type: "text", text: "After the call." }],
        stopReason: "stop",
      },
    ];
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    await screen.findByText("After the call.");
    expect(screen.getByText("Before the call.")).toBeTruthy();
    // The result reached the card, which is the only place it is shown.
    expect(screen.getByText("the cargo manifest")).toBeTruthy();
    expect(screen.getByText("Cargo.toml")).toBeTruthy();

    const scroll = document.querySelector(".chat-scroll") as HTMLElement;
    const text = scroll.textContent ?? "";
    expect(text.indexOf("Before the call.")).toBeLessThan(text.indexOf("read"));
    expect(text.indexOf("read")).toBeLessThan(text.indexOf("After the call."));
    // The card is a row of its own, at the level of the replies around it, not
    // a block hidden inside the assistant message that asked for it.
    expect(document.querySelectorAll(".entry-tool .tool-card").length).toBe(1);
    expect(document.querySelector(".entry-tool")?.parentElement?.className).toBe(
      "chat-transcript",
    );
  });

  it("keeps each tool card between the text blocks that surround it", async () => {
    const user = userEvent.setup();
    render(<App />);

    const composer = await screen.findByLabelText("Message");
    await user.type(composer, "do two things{Enter}");
    await waitFor(() => expect(SERVER.streams).toBe(1));

    SERVER.emit({ type: "agent_start" });
    SERVER.emit({
      type: "message_start",
      message: { role: "assistant", content: [], stopReason: "pending" },
    });

    // A reply that thinks, answers, calls a tool twice, and answers again. The
    // page must read in that order: a pile of cards below a pile of text is a
    // torn transcript.
    const content = [
      { type: "thinking" as const, thinking: "considering" },
      { type: "text" as const, text: "First step." },
      { type: "toolCall" as const, id: "c1", name: "read", arguments: { path: "a.txt" } },
      { type: "toolCall" as const, id: "c2", name: "bash", arguments: { command: "ls" } },
      { type: "text" as const, text: "Second step." },
    ];
    SERVER.emit({ type: "message_start", message: { role: "assistant", content: [], stopReason: "pending" } });
    SERVER.emit({
      type: "message_end",
      message: { role: "assistant", content, stopReason: "stop" },
    });
    for (const [id, name] of [["c1", "read"], ["c2", "bash"]] as const) {
      SERVER.emit({ type: "tool_execution_start", toolCallId: id, toolName: name });
      SERVER.emit({
        type: "tool_execution_end",
        toolCallId: id,
        toolName: name,
        result: { content: [{ type: "text", text: `${name} output` }] },
        isError: false,
        durationMs: 3,
      });
    }

    await screen.findByText("Second step.");
    const transcript = document.querySelector(".chat-transcript") as HTMLElement;
    expect(transcript).toBeTruthy();
    // The four kinds of row are siblings: nothing is nested inside anything else.
    expect([...transcript.children].map((row) => row.className)).toEqual([
      "entry entry-thinking",
      "entry entry-reply",
      "entry entry-tool",
      "entry entry-tool",
      "entry entry-reply",
    ]);
    const textOf = transcript.textContent ?? "";
    expect(textOf.indexOf("Show thinking")).toBeLessThan(textOf.indexOf("First step."));
    expect(textOf.indexOf("First step.")).toBeLessThan(textOf.indexOf("read"));
    expect(textOf.indexOf("read")).toBeLessThan(textOf.indexOf("bash"));
    expect(textOf.indexOf("bash")).toBeLessThan(textOf.indexOf("Second step."));
    expect(document.querySelectorAll(".chat-transcript > * .tool-card").length).toBe(2);
    expect(document.querySelectorAll(".entry-tool").length).toBe(2);
  });

  it("previews a collapsed thinking segment with its opening sentences", async () => {
    const user = userEvent.setup();

    // A stored session whose reply reasons before it answers.
    const reasoning =
      "The tests fail on the empty file. Let me read the manifest first. Then I will know which parser to use.";
    SERVER.sessionMessages = [
      {
        role: "assistant",
        content: [
          { type: "thinking", thinking: reasoning },
          { type: "text", text: "Here is the answer." },
        ],
        stopReason: "stop",
      },
    ];
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);

    // The row is collapsed, and shows the first two sentences beside the button:
    // a reader can tell whether this is the reasoning they want before opening it.
    const head = await waitFor(() => {
      const node = document.querySelector(".entry-thinking .thinking-head");
      if (!node) throw new Error("no thinking row yet");
      return node as HTMLElement;
    });
    expect(head.textContent).toBe(
      "Show thinkingThe tests fail on the empty file. Let me read the manifest first.",
    );
    expect(head.getAttribute("aria-expanded")).toBe("false");
    // The rest of the reasoning is not on screen until the row is opened.
    expect(screen.queryByText(/which parser to use/)).toBeNull();

    await user.click(head);
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(head.textContent).toBe("Hide thinking");
    expect(await screen.findByText(/which parser to use/)).toBeTruthy();
  });

  it("says when the event stream dropped and clears the warning once it reconnects", async () => {
    // A dropped stream can only be reported for a session that has one, so the
    // page is opened on an existing session instead of the new-session URL.
    window.history.replaceState(null, "", "/sessions/session-1");
    render(<App />);
    await screen.findByLabelText("Message");
    await waitFor(() => expect(SERVER.streams).toBe(1));
    expect(screen.queryByText(/disconnected/)).toBeNull();

    // `EventSource` calls `onerror` for a dropped connection; the browser keeps
    // retrying, so the page shows a warning rather than ending the session.
    SERVER.fail();
    expect(await screen.findByText(/disconnected/)).toBeTruthy();

    // The reconnect re-sends `connected`, which clears the warning.
    SERVER.emit({ type: "connected", sessionId: "session-1", isStreaming: false, pendingExtensionUiIds: [] });
    await waitFor(() => expect(screen.queryByText(/disconnected/)).toBeNull());
  });

  it("explains an unreachable server instead of rendering an empty chat", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new Error("connect ECONNREFUSED");
      }),
    );
    render(<App />);

    expect(await screen.findByText("picro is not reachable")).toBeTruthy();
    expect(screen.getByText(/ECONNREFUSED/)).toBeTruthy();
  });
});

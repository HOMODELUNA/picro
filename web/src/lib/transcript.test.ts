import { describe, expect, it } from "vitest";

import type { AgentWireEvent, AssistantMessage } from "../api/types";
import {
  emptyTranscript,
  isRenderable,
  normaliseMessage,
  normaliseMessages,
  reduce,
  toolCards,
  toolOutputText,
  transcriptEntries,
} from "./transcript";

function assistant(content: AssistantMessage["content"], stopReason = "stop"): AssistantMessage {
  return { role: "assistant", content, stopReason };
}

describe("reduce", () => {
  it("streams text deltas into a growing block", () => {
    let state = reduce(emptyTranscript(), {
      type: "message_start",
      message: assistant([]),
    });
    for (const delta of ["Hel", "lo"]) {
      state = reduce(state, {
        type: "message_update",
        assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta },
      });
    }

    expect(state.streaming?.content).toEqual([{ type: "text", text: "Hello" }]);
    expect(state.messages).toEqual([]);
  });

  it("lets the end of a block replace the accumulated deltas", () => {
    let state = reduce(emptyTranscript(), {
      type: "message_start",
      message: assistant([]),
    });
    state = reduce(state, {
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "partial" },
    });
    state = reduce(state, {
      type: "message_update",
      assistantMessageEvent: { type: "text_end", contentIndex: 0, content: "the whole thing" },
    });

    expect(state.streaming?.content).toEqual([{ type: "text", text: "the whole thing" }]);
  });

  it("keeps thinking and text in the order the provider streamed them", () => {
    let state = reduce(emptyTranscript(), {
      type: "message_start",
      message: assistant([]),
    });
    state = reduce(state, {
      type: "message_update",
      assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "why" },
    });
    state = reduce(state, {
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "answer" },
    });

    expect(state.streaming?.content).toEqual([
      { type: "thinking", thinking: "why" },
      { type: "text", text: "answer" },
    ]);
  });

  it("moves the finished assistant message into the transcript", () => {
    const message = assistant([{ type: "text", text: "done" }]);
    let state = reduce(emptyTranscript(), { type: "message_start", message: assistant([]) });
    state = reduce(state, { type: "message_end", message });

    expect(state.messages).toEqual([message]);
    expect(state.streaming).toBeNull();
  });

  it("appends the user message that precedes the reply", () => {
    const user = { role: "user" as const, content: "hi", timestamp: 1 };
    const state = reduce(emptyTranscript(), { type: "message_end", message: user });
    expect(state.messages).toEqual([user]);
  });

  it("absorbs the echo of a message the page already showed", () => {
    // The page appends the user's message when it is sent; the server then
    // echoes it on the stream. One copy, not two.
    const sent = { role: "user" as const, content: "hi", timestamp: 1 };
    const echoed = { role: "user" as const, content: "hi", timestamp: 2 };
    let state = reduce(emptyTranscript(), { type: "message_end", message: sent });
    state = reduce(state, { type: "message_end", message: echoed });
    expect(state.messages).toEqual([sent]);

    // A second, genuinely later message with the same text is still its own
    // message: it is not adjacent to the first one.
    const reply = assistant([{ type: "text", text: "hello" }]);
    state = reduce(state, { type: "message_start", message: assistant([]) });
    state = reduce(state, { type: "message_end", message: reply });
    state = reduce(state, { type: "message_end", message: echoed });
    expect(state.messages.map((message) => message.role)).toEqual(["user", "assistant", "user"]);
  });

  it("does not add a message_start bubble for a user message", () => {
    const state = reduce(emptyTranscript(), {
      type: "message_start",
      message: { role: "user", content: "hi" },
    });
    expect(state.messages).toEqual([]);
    expect(state.streaming).toBeNull();
  });

  it("drops a streamed reply once the run settles", () => {
    let state = reduce(emptyTranscript(), { type: "message_start", message: assistant([]) });
    state = reduce(state, {
      type: "message_update",
      assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "half" },
    });
    state = reduce(state, { type: "agent_settled", aborted: true });

    expect(state.streaming).toBeNull();
    expect(state.messages).toEqual([]);
  });

  it("tracks a tool card from start to end", () => {
    let state = reduce(emptyTranscript(), {
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "read",
      args: { path: "a.txt" },
    });
    expect(state.tools.c1).toMatchObject({ toolName: "read", done: false, isError: false });
    expect(state.toolOrder).toEqual(["c1"]);

    state = reduce(state, {
      type: "tool_execution_update",
      toolCallId: "c1",
      toolName: "read",
      partialResult: { content: [{ type: "text", text: "partial" }] },
    });
    expect(state.tools.c1.partialResult).toBeTruthy();

    state = reduce(state, {
      type: "tool_execution_end",
      toolCallId: "c1",
      toolName: "read",
      result: { content: [{ type: "text", text: "done" }] },
      isError: false,
      durationMs: 12,
    });
    expect(state.tools.c1).toMatchObject({ done: true, durationMs: 12 });
    expect(state.toolOrder).toEqual(["c1"]);
  });

  it("marks a failed tool call so the card can show it", () => {
    let state = reduce(emptyTranscript(), {
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
    });
    state = reduce(state, {
      type: "tool_execution_end",
      toolCallId: "c1",
      toolName: "bash",
      isError: true,
    });
    expect(state.tools.c1.isError).toBe(true);
  });

  it("is idempotent for events the page does not render", () => {
    const state = emptyTranscript();
    const untouched: AgentWireEvent[] = [
      { type: "heartbeat" },
      { type: "agent_start" },
      { type: "agent_end" },
      { type: "prompt_done" },
    ];
    for (const event of untouched) {
      const next = reduce(state, event);
      expect(next.messages).toEqual([]);
      expect(next.streaming).toBeNull();
    }
  });

  it("clears tool cards when a new turn starts", () => {
    let state = reduce(emptyTranscript(), {
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "read",
    });
    state = reduce(state, { type: "agent_start" });
    expect(state.tools).toEqual({});
    expect(state.toolOrder).toEqual([]);
  });

  it("ignores a tool result message for a call it never saw", () => {
    const state = reduce(emptyTranscript(), {
      type: "message_end",
      message: {
        role: "toolResult",
        toolCallId: "unknown",
        toolName: "read",
        content: [],
      },
    });
    expect(state.tools).toEqual({});
  });
});

describe("toolCards", () => {
  it("folds a stored tool result into a card for its call", () => {
    const state = {
      ...emptyTranscript(),
      messages: [
        {
          role: "toolResult" as const,
          toolCallId: "c1",
          toolName: "read",
          content: [{ type: "text", text: "the file" }],
          isError: false,
        },
      ],
    };
    const cards = toolCards(state);
    expect(cards.c1).toMatchObject({ toolName: "read", done: true, isError: false });
    expect(toolOutputText(cards.c1.result)).toBe("the file");
  });

  it("prefers live state for a call the stream reported", () => {
    const state = {
      ...emptyTranscript(),
      messages: [
        {
          role: "toolResult" as const,
          toolCallId: "c1",
          toolName: "read",
          content: [{ type: "text", text: "stored" }],
          isError: false,
        },
      ],
      tools: {
        c1: {
          toolCallId: "c1",
          toolName: "read",
          args: { path: "a.txt" },
          result: { content: [{ type: "text", text: "live" }] },
          isError: true,
          durationMs: 5,
          done: true,
        },
      },
    };
    const cards = toolCards(state);
    expect(toolOutputText(cards.c1.result)).toBe("live");
    expect(cards.c1.isError).toBe(true);
    expect(cards.c1.durationMs).toBe(5);
  });

});

describe("transcriptEntries", () => {
  it("gives the four kinds of event one flat list of siblings", () => {
    // A turn: the user asks, the agent thinks, calls a tool, and answers. The
    // four are rows of one list — no row nests inside another.
    const state = {
      ...emptyTranscript(),
      messages: [
        { role: "user" as const, content: "what is in main?" },
        {
          role: "assistant" as const,
          content: [
            { type: "thinking" as const, thinking: "I should read it" },
            { type: "toolCall" as const, id: "t1", name: "read", arguments: { path: "main.rs" } },
          ],
          stopReason: "toolUse",
        },
        {
          role: "toolResult" as const,
          toolCallId: "t1",
          toolName: "read",
          content: [{ type: "text", text: "fn main() {}" }],
          isError: false,
        },
        {
          role: "assistant" as const,
          content: [{ type: "text" as const, text: "It is the entry point." }],
          stopReason: "stop",
        },
      ],
    };

    const entries = transcriptEntries(state);
    expect(entries.map((entry) => entry.kind)).toEqual([
      "user",
      "thinking",
      "tool",
      "reply",
    ]);
    // The tool row carries the call's outcome, folded in from its `toolResult`.
    const tool = entries[2];
    expect(tool.kind === "tool" && toolOutputText(tool.card.result)).toBe("fn main() {}");
    expect(tool.kind === "tool" && tool.card.args).toEqual({ path: "main.rs" });
  });

  it("keeps one row per block, in the order the provider streamed them", () => {
    const state = {
      ...emptyTranscript(),
      messages: [
        {
          role: "assistant" as const,
          content: [
            { type: "text" as const, text: "first" },
            { type: "toolCall" as const, id: "c1", name: "read", arguments: {} },
            { type: "thinking" as const, thinking: "hmm" },
            { type: "text" as const, text: "second" },
          ],
          stopReason: "stop",
        },
      ],
    };
    expect(transcriptEntries(state).map((entry) => entry.kind)).toEqual([
      "reply",
      "tool",
      "thinking",
      "reply",
    ]);
  });

  it("puts the caret on the last row of a reply still arriving", () => {
    const streaming = {
      ...emptyTranscript(),
      streaming: {
        role: "assistant" as const,
        content: [
          { type: "thinking" as const, thinking: "weighing" },
          { type: "text" as const, text: "half an" },
        ],
      },
    };
    const entries = transcriptEntries(streaming);
    expect(entries.map((entry) => entry.kind)).toEqual(["thinking", "reply"]);
    expect(entries[1].kind === "reply" && entries[1].tail).toBe(true);
    expect(entries[0].kind === "thinking" && entries[0].tail).toBeUndefined();

    // A stream that has produced no block yet still shows the caret.
    const empty = transcriptEntries({
      ...emptyTranscript(),
      streaming: { role: "assistant", content: [] },
    });
    expect(empty.map((entry) => entry.kind)).toEqual(["cursor"]);
  });

  it("says how a reply ended when it produced nothing to read", () => {
    const aborted = transcriptEntries({
      ...emptyTranscript(),
      messages: [{ role: "assistant", content: [], stopReason: "aborted" }],
    });
    expect(aborted).toEqual([
      { kind: "note", key: "m0-n0", text: "The reply was stopped.", failed: false },
    ]);

    const failed = transcriptEntries({
      ...emptyTranscript(),
      messages: [{ role: "assistant", content: [], stopReason: "error", errorMessage: "boom" }],
    });
    expect(failed).toEqual([
      { kind: "note", key: "m0-n0", text: "boom", failed: true },
    ]);

    const silent = transcriptEntries({
      ...emptyTranscript(),
      messages: [{ role: "assistant", content: [], stopReason: "stop" }],
    });
    expect(silent).toEqual([
      { kind: "note", key: "m0-n0", text: "The reply ended without text.", failed: false },
    ]);
  });

  it("still shows a tool call whose reply has not named it yet", () => {
    // The stream reports the execution before the message that carries the call.
    let state = reduce(emptyTranscript(), {
      type: "tool_execution_start",
      toolCallId: "c1",
      toolName: "bash",
      args: { command: "ls" },
    });
    expect(transcriptEntries(state).map((entry) => entry.kind)).toEqual(["tool"]);

    // Once the reply names it, there is one row for the call, not two.
    state = reduce(state, {
      type: "message_end",
      message: {
        role: "assistant",
        content: [{ type: "toolCall", id: "c1", name: "bash", arguments: { command: "ls" } }],
        stopReason: "toolUse",
      },
    });
    const entries = transcriptEntries(state);
    expect(entries.map((entry) => entry.kind)).toEqual(["tool"]);
    expect(entries[0].kind === "tool" && entries[0].card.toolName).toBe("bash");
  });

  it("gives a shell command its own row", () => {
    const state = {
      ...emptyTranscript(),
      messages: [
        {
          role: "bashExecution" as const,
          command: "echo hi",
          output: "hi\n",
          exitCode: 0,
          cancelled: false,
        },
      ],
    };
    expect(transcriptEntries(state)).toEqual([
      {
        kind: "bash",
        key: "m0",
        command: "echo hi",
        output: "hi\n",
        exitCode: 0,
        cancelled: false,
      },
    ]);
  });
});

describe("toolOutputText", () => {
  it("reads content blocks, plain strings, and pi's result object", () => {
    expect(toolOutputText("plain")).toBe("plain");
    expect(toolOutputText({ content: [{ type: "text", text: "a" }, { type: "text", text: "b" }] })).toBe(
      "a\nb",
    );
    expect(toolOutputText({ content: "inline" })).toBe("inline");
    expect(toolOutputText(null)).toBe("");
    expect(toolOutputText(42)).toBe("");
  });
});

describe("normaliseMessage", () => {
  it("drops a role the page does not render", () => {
    // A session file pi wrote can hold a role picro does not model; the server
    // serializes it as `{role:"Unknown"}` with no `content`, and rendering it as
    // an assistant message is what took the page down.
    expect(normaliseMessage({ role: "Unknown" })).toBeNull();
    expect(normaliseMessage({ role: "custom", content: "x" })).toBeNull();
    expect(normaliseMessage(null)).toBeNull();
    expect(normaliseMessage("text")).toBeNull();
  });

  it("flattens a user message whose content is blocks", () => {
    const message = normaliseMessage({
      role: "user",
      content: [
        { type: "text", text: "hello " },
        { type: "image", data: "..." },
        { type: "text", text: "world" },
      ],
    });
    expect(message).toEqual({ role: "user", content: "hello world" });
  });

  it("keeps a plain user message as it is", () => {
    expect(normaliseMessage({ role: "user", content: "hi" })).toEqual({
      role: "user",
      content: "hi",
    });
  });

  it("gives a contentless assistant message an empty block list", () => {
    const message = normaliseMessage({ role: "assistant", stopReason: "stop" });
    expect(message).toEqual({ role: "assistant", stopReason: "stop", content: [] });
    expect(isRenderable(message!)).toBe(true);
  });

  it("normalises a whole window and keeps the order", () => {
    const messages = normaliseMessages([
      { role: "Unknown" },
      { role: "user", content: [{ type: "text", text: "one" }] },
      { role: "assistant", content: [{ type: "text", text: "two" }] },
    ]);
    expect(messages).toEqual([
      { role: "user", content: "one" },
      { role: "assistant", content: [{ type: "text", text: "two" }] },
    ]);
  });

  it("does not crash the reducer on an unknown role in an event", () => {
    // The same shape a session file's unknown role takes, arriving as an event.
    const event = {
      type: "message_end",
      message: { role: "Unknown" },
    } as unknown as AgentWireEvent;
    expect(reduce(emptyTranscript(), event).messages).toEqual([]);
  });
});

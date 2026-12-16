import { describe, expect, it } from "vitest";

import type { AgentWireEvent, AssistantMessage } from "../api/types";
import { emptyTranscript, reduce, toolOutputText } from "./transcript";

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

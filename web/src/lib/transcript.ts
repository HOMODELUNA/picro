/**
 * The transcript reducer: event in, next transcript out.
 *
 * This is a pure function so the tricky part of the page — accumulating streamed
 * deltas into blocks, then replacing them with the authoritative message — is
 * testable without a browser or a server. The component only renders what the
 * reducer produces.
 */

import type {
  AgentMessage,
  AgentWireEvent,
  AssistantMessage,
  AssistantMessageEvent,
  ContentBlock,
  ToolResultMessage,
} from "../api/types";

/** A tool call the stream reported, for its card. */
export type ToolCard = {
  toolCallId: string;
  toolName: string;
  args?: unknown;
  /** Latest partial result, from `tool_execution_update`. */
  partialResult?: unknown;
  result?: unknown;
  isError: boolean;
  durationMs?: number;
  /** Set by `tool_execution_end`; a card without it is still running. */
  done: boolean;
};

/** Everything the transcript view needs. */
export type Transcript = {
  messages: AgentMessage[];
  /** The assistant reply being streamed, if any. */
  streaming: AssistantMessage | null;
  tools: Record<string, ToolCard>;
  /** Tool call ids in the order their cards first appeared. */
  toolOrder: string[];
};

/** An empty transcript, as the page starts from. */
export function emptyTranscript(): Transcript {
  return { messages: [], streaming: null, tools: {}, toolOrder: [] };
}

/**
 * Whether a message is one the transcript renders.
 *
 * The check has to survive a message from another writer: a session file pi
 * wrote may carry a role picro does not model (`custom`, `hookMessage`, ...),
 * which the server serializes as `{ role: "Unknown" }`. Asking `role` is not
 * enough on its own — the renderer would treat an unknown role as an assistant
 * message and read a `content` that is not there — so the four roles this page
 * knows are named here, and nothing else is rendered.
 */
export function isRenderable(message: AgentMessage): boolean {
  return (
    message.role === "user" ||
    message.role === "assistant" ||
    message.role === "toolResult" ||
    message.role === "bashExecution"
  );
}

/**
 * A message as the page can render it, or `null` when it cannot.
 *
 * Two shapes a session file may hold differ from what the page types: a role
 * picro does not model, and a `user` message whose content is an array of
 * blocks (pi stores text parts that way, and a session written by pi or by a
 * future picro version reads back like that). Both are normalized here rather
 * than in the component, so every path into the transcript — a stored history,
 * an older page, an event — gets the same shape.
 */
export function normaliseMessage(raw: unknown): AgentMessage | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const message = raw as Record<string, unknown>;
  const role = message.role;
  if (role === "user") {
    return { ...message, role: "user", content: textOf(message.content) } as AgentMessage;
  }
  if (role === "bashExecution") {
    return message as unknown as AgentMessage;
  }
  if (role === "toolResult") {
    return {
      ...message,
      role: "toolResult",
      content: Array.isArray(message.content) ? message.content : [],
    } as unknown as AgentMessage;
  }
  if (role === "assistant") {
    return {
      ...message,
      role: "assistant",
      content: Array.isArray(message.content) ? message.content : [],
    } as unknown as AgentMessage;
  }
  // A role the page does not know: dropped rather than rendered as an empty
  // assistant bubble.
  return null;
}

/**
 * The text of a message's `content`, which may be a string or blocks.
 *
 * Only text blocks become text: an image or a provider-specific block is not
 * something the transcript can show, and keeping its JSON would be worse than
 * leaving it out.
 */
function textOf(content: unknown): string {
  if (typeof content === "string") {
    return content;
  }
  if (!Array.isArray(content)) {
    return "";
  }
  return content
    .flatMap((block) => {
      if (!block || typeof block !== "object") {
        return [];
      }
      const value = block as { type?: unknown; text?: unknown };
      return value.type === "text" && typeof value.text === "string" ? [value.text] : [];
    })
    .join("");
}

/** Every renderable message of a window, normalized, in order. */
export function normaliseMessages(raw: readonly unknown[]): AgentMessage[] {
  const messages: AgentMessage[] = [];
  for (const entry of raw) {
    const message = normaliseMessage(entry);
    if (message !== null) {
      messages.push(message);
    }
  }
  return messages;
}

/**
 * Apply one event.
 *
 * Returns the same object when the event changes nothing, so React can skip a
 * render for the events this page does not display (`heartbeat`, `queue_update`).
 */
export function reduce(state: Transcript, event: AgentWireEvent): Transcript {
  switch (event.type) {
    case "agent_start":
      return { ...state, streaming: null, tools: {}, toolOrder: [] };

    case "message_start": {
      const message = normaliseMessage(event.message);
      if (!message || !isRenderable(message)) {
        return state;
      }
      if (message.role === "assistant") {
        // The stream announces the assistant message before it has content; the
        // deltas fill it in.
        return { ...state, streaming: message };
      }
      // A user message is shown from the prompt the page sent, and a tool result
      // message duplicates the tool card, so neither joins the transcript here.
      return state;
    }

    case "message_update":
      return applyUpdate(state, event.assistantMessageEvent);

    case "message_end": {
      const message = normaliseMessage(event.message);
      if (!message || !isRenderable(message)) {
        return state;
      }
      if (message.role === "user") {
        // The user's own message is already on screen: the page appends it the
        // moment it is sent, so the composer never looks unresponsive, and the
        // server then echoes it as `message_end`. Appending the echo too would
        // show one message twice, so an echo of what is already the last message
        // is absorbed.
        const last = state.messages[state.messages.length - 1];
        if (last && last.role === "user" && last.content === message.content) {
          return state;
        }
        return { ...state, messages: [...state.messages, message] };
      }
      if (message.role === "assistant") {
        return {
          ...state,
          messages: [...state.messages, message],
          streaming: null,
        };
      }
      if (message.role === "toolResult") {
        return { ...state, tools: finishTool(state.tools, message) };
      }
      return { ...state, messages: [...state.messages, message] };
    }

    case "tool_execution_start":
      return startTool(state, event.toolCallId, event.toolName, event.args);

    case "tool_execution_update":
      return updateTool(state, event.toolCallId, event.toolName, event.partialResult);

    case "tool_execution_end":
      return endTool(state, event);

    case "bash_output":
      // A `!command` the page ran: the record carries the whole output, so it
      // becomes one entry in the transcript rather than a stream of chunks.
      return {
        ...state,
        messages: [
          ...state.messages,
          {
            role: "bashExecution",
            command: event.command,
            output: event.output,
            exitCode: event.exitCode ?? null,
            cancelled: event.cancelled ?? false,
            timestamp: Date.now(),
          },
        ],
      };

    case "agent_settled":
      // A settled run leaves no half-streamed message behind, even when the
      // terminal `message_end` never arrived (abort mid-stream).
      return { ...state, streaming: null };

    default:
      return state;
  }
}

/**
 * Fold one streamed block update into the streaming message.
 *
 * The provider streams a block as `*_start`, many `*_delta`, then `*_end` with
 * the authoritative content. The end replaces whatever the deltas accumulated,
 * so a dropped delta cannot leave a truncated block behind.
 */
function applyUpdate(state: Transcript, update: AssistantMessageEvent): Transcript {
  if (update.type === "done" || update.type === "error") {
    return state;
  }
  if (update.type === "start") {
    return state;
  }

  const current = state.streaming ?? {
    role: "assistant" as const,
    content: [] as ContentBlock[],
  };
  const content = [...current.content];

  switch (update.type) {
    case "text_start":
      content[update.contentIndex] = { type: "text", text: "" };
      break;
    case "text_delta": {
      const block = content[update.contentIndex];
      const text = block?.type === "text" ? block.text : "";
      content[update.contentIndex] = { type: "text", text: text + update.delta };
      break;
    }
    case "text_end":
      content[update.contentIndex] = { type: "text", text: update.content };
      break;
    case "thinking_start":
      content[update.contentIndex] = { type: "thinking", thinking: "" };
      break;
    case "thinking_delta": {
      const block = content[update.contentIndex];
      const thinking = block?.type === "thinking" ? block.thinking : "";
      content[update.contentIndex] = { type: "thinking", thinking: thinking + update.delta };
      break;
    }
    case "thinking_end":
      content[update.contentIndex] = { type: "thinking", thinking: update.content };
      break;
    case "toolcall_start":
      content[update.contentIndex] = {
        type: "toolCall",
        id: "",
        name: "",
        arguments: {},
      };
      break;
    case "toolcall_delta":
      // A partial tool call's JSON is not renderable until its end carries the
      // parsed call, so the delta only keeps the block alive.
      break;
    case "toolcall_end":
      content[update.contentIndex] = {
        type: "toolCall",
        id: update.toolCall.id,
        name: update.toolCall.name,
        arguments: update.toolCall.arguments,
      };
      break;
  }

  return { ...state, streaming: { ...current, content } };
}

function startTool(
  state: Transcript,
  toolCallId: string,
  toolName: string,
  args: unknown,
): Transcript {
  const existing = state.tools[toolCallId];
  const card: ToolCard = {
    ...(existing ?? { isError: false, done: false }),
    toolCallId,
    toolName,
    args: args ?? existing?.args,
  };
  return {
    ...state,
    tools: { ...state.tools, [toolCallId]: card },
    toolOrder: state.toolOrder.includes(toolCallId)
      ? state.toolOrder
      : [...state.toolOrder, toolCallId],
  };
}

function updateTool(
  state: Transcript,
  toolCallId: string,
  toolName: string,
  partialResult: unknown,
): Transcript {
  const existing = state.tools[toolCallId] ?? {
    toolCallId,
    toolName,
    isError: false,
    done: false,
  };
  return {
    ...state,
    tools: {
      ...state.tools,
      [toolCallId]: { ...existing, partialResult: partialResult ?? existing.partialResult },
    },
    toolOrder: state.toolOrder.includes(toolCallId)
      ? state.toolOrder
      : [...state.toolOrder, toolCallId],
  };
}

function endTool(
  state: Transcript,
  event: Extract<AgentWireEvent, { type: "tool_execution_end" }>,
): Transcript {
  const existing = state.tools[event.toolCallId] ?? {
    toolCallId: event.toolCallId,
    toolName: event.toolName,
    isError: false,
    done: false,
  };
  return {
    ...state,
    tools: {
      ...state.tools,
      [event.toolCallId]: {
        ...existing,
        toolName: event.toolName,
        result: event.result,
        isError: event.isError ?? false,
        durationMs: event.durationMs,
        done: true,
      },
    },
    toolOrder: state.toolOrder.includes(event.toolCallId)
      ? state.toolOrder
      : [...state.toolOrder, event.toolCallId],
  };
}

/**
 * Every tool call's card, keyed by call id.
 *
 * A stored transcript has no live card for its calls: the assistant message
 * carries the call itself and the `toolResult` message carries the outcome.
 * Those two are folded into a card here, so a reopened session renders the same
 * cards — in the same place in the reply — as the run that produced them. Live
 * state from the event stream wins, because it is the newer of the two.
 */
export function toolCards(transcript: Transcript): Record<string, ToolCard> {
  const cards: Record<string, ToolCard> = {};
  for (const message of transcript.messages) {
    if (message.role !== "toolResult") {
      continue;
    }
    cards[message.toolCallId] = {
      toolCallId: message.toolCallId,
      toolName: message.toolName,
      result: { content: message.content },
      isError: message.isError ?? false,
      done: true,
    };
  }
  for (const [id, card] of Object.entries(transcript.tools)) {
    cards[id] = { ...cards[id], ...card };
  }
  return cards;
}

/**
 * One row of the transcript.
 *
 * A user message, a piece of the agent's thinking, a tool call, and a stretch of
 * the agent's text are four different things that happened, so each is its own
 * row at the same level as the others — not a block buried inside the assistant
 * message that happened to carry it. A reply that thinks, calls a tool, reads
 * the result and answers again therefore reads as four rows, and each can be
 * styled, collapsed or copied on its own.
 */
export type Entry =
  | { kind: "user"; key: string; text: string }
  | { kind: "reply"; key: string; text: string; tail?: boolean }
  | { kind: "thinking"; key: string; text: string; tail?: boolean }
  | { kind: "tool"; key: string; card: ToolCard }
  | {
      kind: "bash";
      key: string;
      command: string;
      output: string;
      exitCode: number | null;
      cancelled: boolean;
    }
  | { kind: "note"; key: string; text: string; failed?: boolean; tail?: boolean }
  | { kind: "cursor"; key: string };

/**
 * The card for one call: the live or stored card, with the call's own name and
 * arguments filled in.
 *
 * A card built from a stored `toolResult` has the outcome but not what was
 * asked, which is in the call itself; without this the reopened card would lose
 * its summary line.
 */
function callCard(
  cards: Record<string, ToolCard>,
  call: Extract<ContentBlock, { type: "toolCall" }>,
): ToolCard {
  const known = cards[call.id];
  return {
    ...known,
    toolCallId: call.id,
    toolName: known?.toolName || call.name,
    args: known?.args ?? call.arguments,
    isError: known?.isError ?? false,
    done: known?.done ?? false,
  };
}

/**
 * How an assistant message ended, when that is worth saying on its own.
 *
 * A reply with neither text nor a tool call is not nothing: it stopped, failed,
 * or ended silently, and each of those has a sentence of its own.
 */
function replyNotes(message: AssistantMessage, streaming: boolean): string[] {
  const content = Array.isArray(message.content) ? message.content : [];
  const notes: string[] = [];
  if (message.stopReason === "aborted") {
    notes.push("The reply was stopped.");
  } else if (message.stopReason === "error" || message.errorMessage) {
    notes.push(message.errorMessage ?? "The provider returned an error.");
  } else if (
    !streaming &&
    !content.some(
      (block) => (block.type === "text" && block.text.trim()) || block.type === "toolCall",
    )
  ) {
    notes.push("The reply ended without text.");
  }
  return notes;
}

/** Whether a note is a failure, which the page colours differently. */
function noteFailed(message: AssistantMessage): boolean {
  return (
    message.stopReason !== "aborted" &&
    (message.stopReason === "error" || Boolean(message.errorMessage))
  );
}

/**
 * Every row of the transcript, in the order the run produced them.
 *
 * The rows are flat: the transcript has no containing "assistant message" element
 * for a thinking segment and a tool call to be bound into, because they are not
 * one thing. A stored history and a live stream both come through here, so a
 * reopened session reads in the same order as the run that produced it.
 */
export function transcriptEntries(transcript: Transcript): Entry[] {
  const cards = toolCards(transcript);
  const entries: Entry[] = [];
  const named = new Set<string>();

  const pushReply = (message: AssistantMessage, prefix: string, streaming: boolean) => {
    const content = Array.isArray(message.content) ? message.content : [];
    let tail: { kind: "reply" | "thinking" | "note"; tail?: boolean } | null = null;
    content.forEach((block, index) => {
      const key = `${prefix}-b${index}`;
      if (block.type === "thinking" && block.thinking) {
        const entry: Entry = { kind: "thinking", key, text: block.thinking };
        entries.push(entry);
        tail = entry;
      } else if (block.type === "text" && block.text) {
        const entry: Entry = { kind: "reply", key, text: block.text };
        entries.push(entry);
        tail = entry;
      } else if (block.type === "toolCall" && block.id !== "") {
        // A call is only renderable once its end named it; a card keyed by an
        // empty id would be indistinguishable from the next one.
        named.add(block.id);
        entries.push({ kind: "tool", key: `${prefix}-c${index}`, card: callCard(cards, block) });
        tail = null;
      }
    });
    for (const [index, text] of replyNotes(message, streaming).entries()) {
      const entry: Entry = {
        kind: "note",
        key: `${prefix}-n${index}`,
        text,
        failed: noteFailed(message),
      };
      entries.push(entry);
      tail = entry;
    }
    if (streaming) {
      // The caret sits on the last row of a reply that is still arriving. An
      // empty start has no row of its own yet, so the caret gets one.
      if (tail) {
        tail.tail = true;
      } else {
        entries.push({ kind: "cursor", key: `${prefix}-cursor` });
      }
    }
  };

  transcript.messages.forEach((message, index) => {
    const prefix = `m${index}`;
    if (message.role === "user") {
      entries.push({ kind: "user", key: prefix, text: message.content });
    } else if (message.role === "assistant") {
      pushReply(message, prefix, false);
    } else if (message.role === "bashExecution") {
      entries.push({
        kind: "bash",
        key: prefix,
        command: message.command,
        output: message.output,
        exitCode: message.exitCode ?? null,
        cancelled: message.cancelled ?? false,
      });
    }
    // A `toolResult` is folded into its card's row above, so it is not a row of
    // its own.
  });

  if (transcript.streaming) {
    pushReply(transcript.streaming, "streaming", true);
  }

  // A call the stream reported whose reply has not named it yet: its row still
  // belongs in the transcript, at the end where it happened.
  for (const id of transcript.toolOrder) {
    if (named.has(id)) {
      continue;
    }
    const card = cards[id] ?? transcript.tools[id];
    if (card) {
      entries.push({ kind: "tool", key: `orphan-${id}`, card });
    }
  }

  return entries;
}

/** Attach a tool result message's outcome to its card. */
function finishTool(tools: Record<string, ToolCard>, message: ToolResultMessage): Record<string, ToolCard> {
  const existing = tools[message.toolCallId];
  if (!existing) {
    return tools;
  }
  return {
    ...tools,
    [message.toolCallId]: {
      ...existing,
      isError: message.isError ?? existing.isError,
      done: true,
    },
  };
}

/**
 * The text of a tool call's `read`/`bash`-style output, for the card preview.
 *
 * Tool results arrive as content blocks, and pi's own `result` object has the
 * same shape, so both are flattened the same way.
 */
export function toolOutputText(result: unknown): string {
  if (typeof result === "string") {
    return result;
  }
  if (!result || typeof result !== "object") {
    return "";
  }
  const content = (result as { content?: unknown }).content;
  if (typeof content === "string") {
    return content;
  }
  if (Array.isArray(content)) {
    return content
      .map((block) => {
        if (block && typeof block === "object" && typeof (block as { text?: unknown }).text === "string") {
          return (block as { text: string }).text;
        }
        return "";
      })
      .filter(Boolean)
      .join("\n");
  }
  return "";
}

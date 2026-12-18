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

/** Whether a message is one the transcript renders. */
export function isRenderable(message: AgentMessage): boolean {
  return (
    message.role === "user" ||
    message.role === "assistant" ||
    message.role === "toolResult" ||
    message.role === "bashExecution"
  );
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
      const message = event.message;
      if (!isRenderable(message)) {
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
      const message = event.message;
      if (!isRenderable(message)) {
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

/** The ids of every tool call an assistant message names, in order. */
export function calledToolIds(messages: AgentMessage[], streaming: AssistantMessage | null): string[] {
  const ids: string[] = [];
  for (const message of streaming ? [...messages, streaming] : messages) {
    if (message.role !== "assistant") {
      continue;
    }
    for (const block of message.content) {
      if (block.type === "toolCall" && block.id && !ids.includes(block.id)) {
        ids.push(block.id);
      }
    }
  }
  return ids;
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

/**
 * One message of the transcript.
 *
 * The shape follows pi-web's `MessageView`: a user message is a plain quoted
 * block, an assistant message carries collapsible thinking ahead of its answer,
 * and a failed or aborted reply says so instead of looking empty.
 *
 * An assistant message's blocks render in the order the provider produced them,
 * tool calls included. A reply that reasons, calls a tool, reads the result and
 * answers again therefore reads as one reply — thinking, card, answer — instead
 * of one pile of thinking over one pile of cards.
 */

import { useState } from "react";

import { MarkdownBody } from "@/components/MarkdownBody";
import { ToolCallCard } from "@/components/ToolCallCard";
import type { AgentMessage, AssistantMessage, ContentBlock } from "@/api/types";
import type { ToolCard } from "@/lib/transcript";

/**
 * The card for one call: the live or stored card, with the call's own name and
 * arguments filled in.
 *
 * A card built from a stored `toolResult` has the outcome but not what was
 * asked, which is in the call itself; without this the reopened card would lose
 * its summary line.
 */
function cardFor(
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

/** Whether a reply ended without producing anything the user can read. */
function replyState(message: AssistantMessage): "ok" | "aborted" | "error" | "empty" {
  if (message.stopReason === "aborted") {
    return "aborted";
  }
  if (message.stopReason === "error" || message.errorMessage) {
    return "error";
  }
  // A reply from a session file may carry no `content` at all (a role picro does
  // not model, or a truncated record). Reaching for `.some` on it would take the
  // whole page down, so the missing case reads as an empty reply.
  const content = Array.isArray(message.content) ? message.content : [];
  const hasText = content.some(
    (block) => (block.type === "text" && block.text.trim()) || block.type === "toolCall",
  );
  return hasText ? "ok" : "empty";
}

/** The blocks of a reply, in order, with empty ones dropped. */
function blocks(message: AssistantMessage): ContentBlock[] {
  if (!Array.isArray(message.content)) {
    return [];
  }
  return message.content.filter(
    (block) =>
      (block.type === "text" && block.text) ||
      (block.type === "thinking" && block.thinking) ||
      // A call is only renderable once its end named it; a card keyed by an
      // empty id would be indistinguishable from the next one.
      (block.type === "toolCall" && block.id !== ""),
  );
}

function ThinkingBlock({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="thinking">
      <button type="button" className="thinking-head" onClick={() => setOpen((value) => !value)}>
        {open ? "Hide thinking" : "Show thinking"}
      </button>
      {open ? <MarkdownBody text={text} compact /> : null}
    </div>
  );
}

export function MessageView({
  message,
  streaming,
  cards = {},
}: {
  message: AgentMessage;
  /** The reply is still arriving; its cursor is shown. */
  streaming?: boolean;
  /** Tool cards by call id, so a call renders where the reply made it. */
  cards?: Record<string, ToolCard>;
}) {
  if (message.role === "user") {
    return (
      <article className="message message-user">
        <div className="message-body">
          <MarkdownBody text={message.content} />
        </div>
      </article>
    );
  }

  if (message.role === "bashExecution") {
    return (
      <article className="message message-bash">
        <div className="message-label">$ {message.command}</div>
        <pre className="bash-output">{message.output}</pre>
      </article>
    );
  }

  if (message.role === "toolResult") {
    // Tool results render as their card, which the transcript keeps separately.
    return null;
  }

  const state = replyState(message);
  return (
    <article className={`message message-assistant message-${state}`}>
      <div className="message-body">
        {blocks(message).map((block, index) =>
          block.type === "thinking" ? (
            <ThinkingBlock key={index} text={block.thinking} />
          ) : block.type === "toolCall" ? (
            <div className="tool-cards" key={block.id || index}>
              <ToolCallCard card={cardFor(cards, block)} />
            </div>
          ) : block.type === "text" ? (
            <MarkdownBody key={index} text={block.text} />
          ) : null,
        )}

        {state === "aborted" ? <p className="message-note">The reply was stopped.</p> : null}
        {state === "error" ? (
          <p className="message-note message-note-error">
            {message.errorMessage ?? "The provider returned an error."}
          </p>
        ) : null}
        {state === "empty" && !streaming ? (
          <p className="message-note">The reply ended without text.</p>
        ) : null}
        {streaming ? <span className="cursor" aria-hidden="true" /> : null}
      </div>
    </article>
  );
}

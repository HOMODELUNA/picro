/**
 * One message of the transcript.
 *
 * The shape follows pi-web's `MessageView`: a user message is a plain quoted
 * block, an assistant message carries collapsible thinking ahead of its answer,
 * and a failed or aborted reply says so instead of looking empty.
 */

import { useState } from "react";

import { MarkdownBody } from "@/components/MarkdownBody";
import type { AgentMessage, AssistantMessage, ContentBlock } from "@/api/types";

/** Whether a reply ended without producing anything the user can read. */
function replyState(message: AssistantMessage): "ok" | "aborted" | "error" | "empty" {
  if (message.stopReason === "aborted") {
    return "aborted";
  }
  if (message.stopReason === "error" || message.errorMessage) {
    return "error";
  }
  const hasText = message.content.some(
    (block) => (block.type === "text" && block.text.trim()) || block.type === "toolCall",
  );
  return hasText ? "ok" : "empty";
}

/** The text and thinking blocks of a reply, in order. */
function blocks(message: AssistantMessage): ContentBlock[] {
  return message.content.filter(
    (block) => (block.type === "text" && block.text) || (block.type === "thinking" && block.thinking),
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
}: {
  message: AgentMessage;
  /** The reply is still arriving; its cursor is shown. */
  streaming?: boolean;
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

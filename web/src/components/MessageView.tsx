/**
 * One row of the transcript.
 *
 * Four things happen in a session — the user writes, the agent thinks, the agent
 * calls a tool, the agent answers — and they are four different events, so they
 * are four rows at the same level. Nothing is nested inside anything else: a
 * thinking segment is not a child of the answer that follows it, and a tool card
 * is not a child of the reply that asked for it. A turn that reasons, calls a
 * tool, reads the result and answers again therefore reads as a stack of rows,
 * each of which can be styled, collapsed or copied on its own.
 *
 * The rows themselves are decided by `transcriptEntries` in `lib/transcript`;
 * this file only draws one of them.
 */

import { useState } from "react";

import { MarkdownBody } from "@/components/MarkdownBody";
import { ToolCallCard } from "@/components/ToolCallCard";
import { thinkingPreview } from "@/lib/thinking";
import type { Entry } from "@/lib/transcript";

/**
 * A reasoning segment, collapsed until the reader asks for it.
 *
 * Collapsed, it still shows the first few sentences: a row that only says "show
 * thinking" gives the reader nothing to decide with, while the opening of the
 * reasoning is what tells them whether this is the segment they want open.
 */
function ThinkingRow({ text, tail }: { text: string; tail?: boolean }) {
  const [open, setOpen] = useState(false);
  const preview = thinkingPreview(text);
  return (
    <div className="entry entry-thinking">
      <button
        type="button"
        className="thinking-head"
        aria-expanded={open}
        aria-label={preview ? `Thinking: ${preview}` : "Thinking"}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="thinking-label">{open ? "Hide thinking" : "Show thinking"}</span>
        {!open && preview ? <span className="thinking-preview">{preview}</span> : null}
      </button>
      {open ? <MarkdownBody text={text} compact /> : null}
      {tail ? <span className="cursor" aria-hidden="true" /> : null}
    </div>
  );
}

export function MessageView({ entry }: { entry: Entry }) {
  switch (entry.kind) {
    case "user":
      return (
        <article className="entry entry-user">
          <MarkdownBody text={entry.text} />
        </article>
      );

    case "reply":
      return (
        <article className="entry entry-reply">
          <MarkdownBody text={entry.text} />
          {entry.tail ? <span className="cursor" aria-hidden="true" /> : null}
        </article>
      );

    case "thinking":
      return <ThinkingRow text={entry.text} tail={entry.tail} />;

    case "tool":
      return (
        <div className="entry entry-tool">
          <ToolCallCard card={entry.card} />
        </div>
      );

    case "bash":
      return (
        <article className="entry entry-bash">
          <div className="bash-command">$ {entry.command}</div>
          <pre className="bash-output">{entry.output}</pre>
        </article>
      );

    case "note":
      return (
        <p className={entry.failed ? "entry entry-note entry-note-error" : "entry entry-note"}>
          {entry.text}
          {entry.tail ? <span className="cursor" aria-hidden="true" /> : null}
        </p>
      );

    case "cursor":
      return (
        <div className="entry entry-cursor">
          <span className="cursor" aria-hidden="true" />
        </div>
      );
  }
}

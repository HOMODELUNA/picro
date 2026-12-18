/**
 * The tool call card.
 *
 * A tool call is the part of a turn a user watches while waiting, so the card
 * shows what is running, what it produced, and whether it failed — without
 * dumping a whole file read into the transcript. The output collapses to a
 * preview the user can expand.
 *
 * A tool's output is plain text, never Markdown: it is what a command printed or
 * a file contained, and rendering it as Markdown would eat the asterisks, pipes
 * and hashes the user is trying to read. A `**bold**` in a build log stays a
 * `**bold**` in a build log.
 */

import { useState } from "react";

import { toolOutputText, type ToolCard as Card } from "@/lib/transcript";

/** How much of a tool's output the collapsed card shows. */
const PREVIEW_LINES = 12;

function preview(text: string): { shown: string; hidden: number } {
  const lines = text.split("\n");
  if (lines.length <= PREVIEW_LINES) {
    return { shown: text, hidden: 0 };
  }
  return { shown: lines.slice(0, PREVIEW_LINES).join("\n"), hidden: lines.length - PREVIEW_LINES };
}

/** The one-line summary of a call's arguments. */
function argumentSummary(args: unknown): string {
  if (!args || typeof args !== "object") {
    return "";
  }
  const record = args as Record<string, unknown>;
  for (const key of ["path", "command", "pattern", "url"]) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.length > 120 ? `${value.slice(0, 120)}…` : value;
    }
  }
  return "";
}

export function ToolCallCard({ card }: { card: Card }) {
  const [expanded, setExpanded] = useState(false);
  // The end of a call carries the authoritative result; an update only has a
  // partial one, so it is shown only while the call is still running.
  const text = toolOutputText(card.result) || toolOutputText(card.partialResult);
  const { shown, hidden } = preview(text);
  const summary = argumentSummary(card.args);
  const status = card.done ? (card.isError ? "failed" : "done") : "running";

  return (
    <div className={`tool-card tool-${status}`}>
      <button
        type="button"
        className="tool-head"
        onClick={() => setExpanded((value) => !value)}
        aria-expanded={expanded}
      >
        <span className="tool-status" aria-hidden="true" />
        <span className="tool-name">{card.toolName || "tool"}</span>
        {summary ? <span className="tool-summary">{summary}</span> : null}
        <span className="tool-meta">
          {status === "running" ? "running" : null}
          {card.durationMs !== undefined ? `${card.durationMs} ms` : null}
        </span>
      </button>

      {text ? (
        <div className="tool-body">
          <pre className="tool-output">{expanded ? text : shown}</pre>
          {hidden > 0 && !expanded ? (
            <button type="button" className="tool-more" onClick={() => setExpanded(true)}>
              Show {hidden} more lines
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

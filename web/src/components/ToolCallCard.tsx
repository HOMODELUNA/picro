/**
 * The tool call card.
 *
 * A tool call is the part of a turn a user watches while waiting, so the card
 * shows what is running, what it produced, and whether it failed — without
 * dumping a whole file read into the transcript. The output collapses to a
 * preview the user can expand.
 *
 * A call's own argument is not always one line. A `bash` command is often several
 * — a loop, a heredoc, a chain joined by newlines — and even a single line can be
 * long enough to run past the header. Either way the header keeps a short form,
 * and that short form is itself the control: clicking it shows the whole
 * argument in place, clicking it again puts it back. A command squeezed onto the
 * header line would read as something that was never run.
 *
 * A tool's output is plain text, never Markdown: it is what a command printed or
 * a file contained, and rendering it as Markdown would eat the asterisks, pipes
 * and hashes the user is trying to read. A `**bold**` in a build log stays a
 * `**bold**` in a build log.
 */

import { useState } from "react";

import { toolArgument } from "@/lib/tool-args";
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

export function ToolCallCard({ card }: { card: Card }) {
  const [expanded, setExpanded] = useState(false);
  // The command's own disclosure: a long command is worth reading in full
  // without also opening the output it printed.
  const [commandOpen, setCommandOpen] = useState(false);
  // The end of a call carries the authoritative result; an update only has a
  // partial one, so it is shown only while the call is still running.
  const text = toolOutputText(card.result) || toolOutputText(card.partialResult);
  const { shown, hidden } = preview(text);
  const argument = toolArgument(card.args);
  // Either more than one line, or a line too long for the header: the header
  // shows a short form, and that short form is what expands.
  const disclosure = argument?.truncated ?? false;
  const summary = argument?.line ?? "";
  const status = card.done ? (card.isError ? "failed" : "done") : "running";

  return (
    <div className={`tool-card tool-${status}`}>
      <div className="tool-head">
        <button
          type="button"
          className="tool-toggle"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
        >
          <span className="tool-status" aria-hidden="true" />
          <span className="tool-name">{card.toolName || "tool"}</span>
        </button>
        {summary ? (
          disclosure ? (
            // The short form is the control for the whole argument: clicking the
            // command itself opens it in place, clicking again closes it.
            <button
              type="button"
              className="tool-summary tool-summary-open"
              aria-expanded={commandOpen}
              title={commandOpen ? undefined : argument?.text}
              onClick={() => setCommandOpen((value) => !value)}
            >
              {commandOpen ? argument?.text : summary}
            </button>
          ) : (
            <span className="tool-summary">{summary}</span>
          )
        ) : null}
        <span className="tool-meta">
          {status === "running" ? "running" : null}
          {card.durationMs !== undefined ? `${card.durationMs} ms` : null}
        </span>
      </div>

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

/**
 * The argument a tool call is best summarized by, and how much of it fits on
 * the card's header line.
 *
 * A card's header names the call and then says what it was called with — the
 * file it read, the command it ran, the pattern it searched for. Only one of
 * those is worth a line, and which one depends on the tool, so this picks the
 * first key the call actually has.
 *
 * Not every argument fits on that line. A `bash` command is often several lines
 * (a loop, a heredoc, a chain joined by newlines), and a single line can be long
 * enough to run off the end of the header on its own. Either way the header keeps
 * a short form and the card offers the whole argument: a command squeezed into
 * the header would read as something that was never run.
 */

/** The argument worth showing on a call's header line, and how it is cut. */
export type ToolArgument = {
  /** Which key it came from: `command`, `path`, `pattern`, or `url`. */
  key: string;
  /** The value as the tool was called with, untouched. */
  text: string;
  /** What the header line shows: the value, or as much of it as fits. */
  line: string;
  /** True when the header does not show the whole value. */
  truncated: boolean;
};

/** The keys a call is summarized by, in the order a card looks for them. */
const SUMMARY_KEYS = ["path", "command", "pattern", "url"];

/** The longest header line, in characters, before the value is cut. */
export const ARGUMENT_LINE_LIMIT = 120;

/**
 * The header's one-line view of `text`.
 *
 * Only the first line is kept — the rest of a multi-line value is not the header
 * line's business — and a first line longer than `limit` is cut. Both cuts are
 * marked with an ellipsis, so the header never reads as the whole of something
 * that ran past it.
 */
export function argumentLine(text: string, limit = ARGUMENT_LINE_LIMIT): string {
  const trimmed = text.trim();
  const lines = trimmed.split(/\r?\n/);
  const first = lines[0] ?? "";
  const cut = first.length > limit ? `${first.slice(0, limit)}…` : first;
  return lines.length > 1 ? `${cut} …` : cut;
}

/** Whether the header would show less than the whole of `text`. */
export function argumentTruncated(text: string, limit = ARGUMENT_LINE_LIMIT): boolean {
  const trimmed = text.trim();
  return /[\r\n]/.test(trimmed) || (trimmed.split(/\r?\n/)[0] ?? "").length > limit;
}

/** The argument a call is summarized by, or `null` when it has none of them. */
export function toolArgument(args: unknown, limit = ARGUMENT_LINE_LIMIT): ToolArgument | null {
  if (!args || typeof args !== "object") {
    return null;
  }
  const record = args as Record<string, unknown>;
  for (const key of SUMMARY_KEYS) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return {
        key,
        text: value,
        line: argumentLine(value, limit),
        truncated: argumentTruncated(value, limit),
      };
    }
  }
  return null;
}

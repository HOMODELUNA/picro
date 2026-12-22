/**
 * A one-line glimpse of a thinking segment.
 *
 * A collapsed thinking row still has to say something: the reader is deciding
 * whether this is the reasoning they were looking for, and a bare "show
 * thinking" gives them nothing to decide with. So the row shows the first few
 * sentences of the reasoning beside the button, cut so it reads as one line.
 *
 * The text is plain: it goes into a single-line span, so the Markdown markers a
 * model writes (`**`, backticks, list dashes) and the whitespace that would
 * break the line are flattened out rather than rendered.
 */

/** How many sentences the preview keeps before it gives up. */
const PREVIEW_SENTENCES = 2;

/** The longest preview, in characters, before it is cut with an ellipsis. */
const PREVIEW_CHARS = 160;

/** Terminal escapes some models write into their reasoning. */
// eslint-disable-next-line no-control-regex
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]/g;

/**
 * The first few sentences of `text`, on one line.
 *
 * Sentences end at `.`, `!`, `?`, `。`, `！` or `？` followed by whitespace or
 * the end of the text, so a decimal point or a file name does not count as the
 * end of a sentence. When a segment has no sentence ending in its first few
 * characters the preview falls back to the leading run up to the cap rather than
 * showing nothing.
 */
export function thinkingPreview(text: string): string {
  const flat = text.replace(ANSI, "").replace(/\s+/g, " ").trim();
  if (!flat) {
    return "";
  }

  let end = 0;
  let sentences = 0;
  while (end < flat.length) {
    const char = flat[end];
    const closes = char === "." || char === "!" || char === "?" || char === "。" || char === "！" || char === "？";
    if (closes) {
      // Take any run of terminators (`?!`, `...`) as finishing one sentence.
      let stop = end + 1;
      while (stop < flat.length && /[.!?。！？]/.test(flat[stop] ?? "")) {
        stop += 1;
      }
      const next = flat[stop];
      if (next === undefined || next === " ") {
        sentences += 1;
        end = stop;
        if (sentences >= PREVIEW_SENTENCES) {
          // Stopping on a complete sentence needs no ellipsis: the full stop is
          // already where a reader expects the line to end.
          return flat.slice(0, end).trimEnd();
        }
        continue;
      }
    }
    end += 1;
  }

  // No sentence end within the cap: cut the leading run and say it was cut.
  if (flat.length <= PREVIEW_CHARS) {
    return flat;
  }
  return `${flat.slice(0, PREVIEW_CHARS).trimEnd()}…`;
}

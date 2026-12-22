/**
 * Bytes written the way a reader reads them.
 *
 * A preview's status bar says how big the file is: `13 B` for a snippet, `1.2 KB`
 * for a source file, `2.4 MB` for a log. The same three steps pi-web's file
 * viewer uses, so a size looks the same in both.
 */

/** `bytes` in B, KB or MB, with one decimal once it leaves bytes behind. */
export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * How many lines a text has.
 *
 * A file that ends in a newline has as many lines as it has newlines, not one
 * more: the trailing `\n` closes the last line rather than starting an empty one.
 */
export function lineCount(text: string): number {
  if (!text) {
    return 0;
  }
  const lines = text.split("\n").length;
  return text.endsWith("\n") ? lines - 1 : lines;
}

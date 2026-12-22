/**
 * The bar above a file preview: what the file is, how big it is, and the two
 * things a reader does with it.
 *
 * The tab above says which file is open. This bar says what is inside it — its
 * language, its line count, its size — and offers the two gestures that follow
 * from reading it: put its path in the message box as an `@` reference, or save
 * its bytes. Both are here rather than only on the tree row because a file read
 * in the panel is the file someone is looking at, and reaching back to the tree
 * to name it is a trip for nothing.
 *
 * The download is a plain link with `download`, so the browser saves the bytes
 * itself instead of the page holding them in memory.
 */

import { fileDownloadUrl } from "@/api/client";
import { nameOf } from "@/hooks/useFileTree";
import { formatSize, lineCount } from "@/lib/size";
import type { FileContents } from "@/api/types";

/** The words that describe a file at a glance: `rust · 12 lines · 240 B`. */
export function fileSummary(file: FileContents): string {
  if (file.kind === "binary") {
    return `binary · ${formatSize(file.size)}`;
  }
  const parts: string[] = [];
  if (file.language) {
    parts.push(file.language);
  }
  parts.push(`${lineCount(file.text ?? "")} lines`);
  parts.push(formatSize(file.size));
  return parts.join(" · ");
}

export function FileStatusBar({
  file,
  cwd,
  onMention,
}: {
  file: FileContents;
  /** The project the file belongs to, which is what a download names. */
  cwd: string;
  /** Write this file's path into the composer as a file reference. */
  onMention?: (path: string, isDir: boolean) => void;
}) {
  const summary = fileSummary(file);
  const name = nameOf(file.path);
  return (
    <div className="file-status">
      <span className="file-status-path" title={file.path}>
        {file.path}
      </span>
      <span className="file-status-meta" title={summary}>
        {summary}
      </span>
      <span className="file-status-actions">
        {onMention ? (
          <button
            type="button"
            className="file-action file-mention"
            title="Mention this path in the message"
            aria-label={`Mention ${file.path}`}
            onClick={() => onMention(file.path, false)}
          >
            @
          </button>
        ) : null}
        <a
          className="file-action file-download"
          href={fileDownloadUrl(file.path, cwd)}
          download={name}
          title="Download this file"
          aria-label={`Download ${file.path}`}
        >
          ↓
        </a>
      </span>
    </div>
  );
}

/**
 * One file, drawn as a document: the status bar above it and the text below.
 *
 * Every place that shows a file — the tree's preview and the documents opened by
 * following a link — draws it through here, so the bar (language, lines, size,
 * `@` mention, download) and the way a type is rendered stay one thing rather
 * than two that can drift apart.
 *
 * Markdown is rendered; everything else keeps its whitespace, which is what a
 * source file needs. A binary file has no text to show, so the bar and the
 * download it carries are all there is.
 */

import { FileStatusBar } from "@/components/FileStatusBar";
import { MarkdownBody } from "@/components/MarkdownBody";
import { highlight, isHighlighted } from "@/lib/highlight";
import type { FileContents } from "@/api/types";

export function FileDocument({
  file,
  cwd,
  onMention,
  onFollowLink,
}: {
  file: FileContents;
  /** The project the file belongs to, which is what a download names. */
  cwd: string;
  /** Write a file reference into the composer's draft. */
  onMention?: (path: string, isDir: boolean) => void;
  /**
   * Follow a link inside the document. A previewed README's `docs/guide.md` is
   * a file of the project: opening it here keeps the reader in the panel
   * instead of sending them to a second browser tab. Returns true when the link
   * was one of ours; an external link is left to the browser.
   */
  onFollowLink?: (href: string) => boolean;
}) {
  const bar = <FileStatusBar file={file} cwd={cwd} onMention={onMention} />;

  if (file.kind === "binary") {
    return (
      <div className="file-view">
        {bar}
        <p className="file-note">
          {file.path} is a binary file ({file.size} bytes). picro shows text previews
          only.
        </p>
      </div>
    );
  }

  const text = file.text ?? "";
  if (file.language === "markdown") {
    return (
      <div className="file-view">
        {bar}
        <div className="file-preview">
          <MarkdownBody text={text} onFollowLink={onFollowLink} />
        </div>
      </div>
    );
  }

  const language = file.language;
  const html = language && isHighlighted(language) ? highlight(text, language) : null;
  return (
    <div className="file-view">
      {bar}
      <div className="file-preview">
        <pre className="file-code">
          {html ? (
            <code dangerouslySetInnerHTML={{ __html: html }} />
          ) : (
            <code>{text}</code>
          )}
        </pre>
      </div>
    </div>
  );
}

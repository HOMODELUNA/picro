/**
 * The files half of the left column: a lazy project tree and a search box.
 *
 * It sits below the session list, in the same column. The preview is not here:
 * a file is a document to read, so it opens in the right-hand panel where it has
 * the whole screen height instead of the bottom third of a sidebar.
 *
 * The panel exists only when the build supports it — `capabilities.supports("files")`
 * decides, which is why a build without it shows no entry rather than an empty
 * panel. What it shows is what the server allowed: an entry the roots check refuses
 * comes back as an error, and the panel repeats the server's words rather than
 * inventing its own.
 */

import { useState } from "react";

import { MarkdownBody } from "@/components/MarkdownBody";
import { describe } from "@/hooks/useAgentSession";
import { parentOf, type FileTree } from "@/hooks/useFileTree";
import { highlight, isHighlighted } from "@/lib/highlight";

/** Render the file being previewed the way its type deserves. */
export function Preview({
  tree,
  onFollowLink,
}: {
  tree: FileTree;
  /**
   * Follow a link inside the document. A previewed README's `docs/guide.md` is
   * a file of the project: opening it here keeps the reader in the panel
   * instead of sending them to a second browser tab. Returns true when the link
   * was one of ours; an external link is left to the browser.
   */
  onFollowLink?: (from: string, href: string) => boolean;
}) {
  const file = tree.preview;
  if (tree.loadingPreview) {
    return <p className="file-note">Loading…</p>;
  }
  if (tree.previewError) {
    return (
      <p className="file-note file-error" role="alert">
        {tree.previewError}
      </p>
    );
  }
  if (!file) {
    return <p className="file-note">Choose a file to preview it.</p>;
  }
  if (file.kind === "binary") {
    return (
      <p className="file-note">
        {file.path} is a binary file ({file.size} bytes). picro shows text previews
        only.
      </p>
    );
  }

  const text = file.text ?? "";
  // Markdown is rendered; everything else keeps its whitespace, which is what a
  // source file needs.
  if (file.language === "markdown") {
    return (
      <div className="file-preview">
        <MarkdownBody
          text={text}
          onFollowLink={
            onFollowLink ? (href) => onFollowLink(file.path, href) : undefined
          }
        />
      </div>
    );
  }

  const language = file.language;
  const html = language && isHighlighted(language) ? highlight(text, language) : null;
  return (
    <div className="file-preview">
      <pre className="file-code">
        {html ? (
          <code dangerouslySetInnerHTML={{ __html: html }} />
        ) : (
          <code>{text}</code>
        )}
      </pre>
    </div>
  );
}

/** One directory's children, expanded on request. */
function Directory({
  tree,
  path,
  depth,
}: {
  tree: FileTree;
  path: string;
  depth: number;
}) {
  const directory = tree.directories[path];
  if (!directory) {
    return null;
  }
  if (directory.error) {
    return (
      <p className="file-note file-error" style={{ paddingLeft: `${depth * 0.75}rem` }}>
        {directory.error}
      </p>
    );
  }

  return (
    <ul className="file-list">
      {directory.entries.map((entry) => {
        const child = entry.path;
        const isOpen = tree.expanded.has(child);
        return (
          <li key={child}>
            <button
              type="button"
              className={
                entry.isDir
                  ? `file-row file-dir${isOpen ? " open" : ""}`
                  : "file-row file-file"
              }
              style={{ paddingLeft: `${depth * 0.75 + 0.4}rem` }}
              title={entry.escaping ? "This link points outside the project" : child}
              disabled={entry.escaping}
              onClick={() => {
                if (entry.isDir) {
                  if (isOpen) {
                    tree.collapse(child);
                  } else {
                    void tree.open(child);
                  }
                } else {
                  void tree.previewFile(child);
                }
              }}
            >
              <span className="file-name">{entry.name}</span>
              {entry.escaping ? <span className="file-badge">outside</span> : null}
            </button>
            {entry.isDir && isOpen ? (
              <Directory tree={tree} path={child} depth={depth + 1} />
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

export function FilePanel({ tree }: { tree: FileTree }) {
  const [query, setQuery] = useState("");

  return (
    <section className="file-panel" aria-label="Files">
      <div className="file-panel-head">
        <h2>Files</h2>
        <input
          type="search"
          className="file-search"
          placeholder="Search files…"
          aria-label="Search files"
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            if (!event.target.value.trim()) {
              tree.clearSearch();
            }
          }}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              void tree.search(query);
            }
          }}
        />
      </div>

      <div className="file-panel-body">
        {tree.results ? (
          <ul className="file-list">
            {tree.results.length === 0 ? (
              <li className="file-note">No file matches that.</li>
            ) : null}
            {tree.results.map((entry) => (
              <li key={entry.path}>
                <button
                  type="button"
                  className="file-row file-file"
                  title={entry.path}
                  onClick={() => void tree.previewFile(entry.path)}
                >
                  <span className="file-name">{entry.path}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <Directory tree={tree} path="" depth={0} />
        )}
      </div>

    </section>
  );
}

/** The parent directory of a path, exported for the tree's tests. */
export { parentOf };

/** A message for a file request that failed. */
export { describe as describeFileError };

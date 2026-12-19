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
 *
 * Hovering a row offers two actions: `@` writes the path into the composer as a
 * file reference, and a file (not a folder) also offers a download of its own
 * bytes. Both are hidden until hover or keyboard focus so the tree stays a tree,
 * and both are real buttons: a pointer is not the only way to reach them.
 */

import { useState } from "react";

import { fileDownloadUrl } from "@/api/client";
import { MarkdownBody } from "@/components/MarkdownBody";
import { describe } from "@/hooks/useAgentSession";
import { nameOf, parentOf, type FileTree } from "@/hooks/useFileTree";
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

/**
 * The actions a row offers on hover: mention the path, and download a file.
 *
 * A folder can only be mentioned — its path ends in `/` so the model reads it as
 * a folder — while a file also gets the download link. The link is an `<a>` with
 * `download`, so the browser saves the bytes itself instead of the page holding
 * them in memory.
 */
function RowActions({
  path,
  isDir,
  cwd,
  onMention,
}: {
  path: string;
  isDir: boolean;
  cwd: string;
  onMention?: (path: string, isDir: boolean) => void;
}) {
  return (
    <span className="file-actions">
      {onMention ? (
        <button
          type="button"
          className="file-action file-mention"
          title="Mention this path in the message"
          aria-label={`Mention ${path}`}
          // The row's own click would open the file or toggle the folder; the
          // action is a separate gesture on the same row.
          onClick={(event) => {
            event.stopPropagation();
            onMention(path, isDir);
          }}
        >
          @
        </button>
      ) : null}
      {isDir ? null : (
        <a
          className="file-action file-download"
          href={fileDownloadUrl(path, cwd)}
          download={nameOf(path)}
          title="Download this file"
          aria-label={`Download ${path}`}
          onClick={(event) => event.stopPropagation()}
        >
          ↓
        </a>
      )}
    </span>
  );
}

/** One directory's children, expanded on request. */
function Directory({
  tree,
  path,
  depth,
  cwd,
  onMention,
}: {
  tree: FileTree;
  path: string;
  depth: number;
  cwd: string;
  onMention?: (path: string, isDir: boolean) => void;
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
          <li key={child} className="file-item">
            {/* The row and its hover actions share one box; an expanded folder's
                children are listed below that box, never beside it. */}
            <div className="file-line">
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
              {/* An escaping link is not a file of the project: mentioning or
                  downloading it would name something the server will refuse. */}
              {entry.escaping ? null : (
                <RowActions
                  path={child}
                  isDir={entry.isDir}
                  cwd={cwd}
                  onMention={onMention}
                />
              )}
            </div>
            {entry.isDir && isOpen ? (
              <Directory
                tree={tree}
                path={child}
                depth={depth + 1}
                cwd={cwd}
                onMention={onMention}
              />
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

export function FilePanel({
  tree,
  cwd,
  onMention,
}: {
  tree: FileTree;
  /** The project folder a download names, so a relative path means its file. */
  cwd: string;
  /** Write a file reference into the composer's draft. */
  onMention?: (path: string, isDir: boolean) => void;
}) {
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
              <li key={entry.path} className="file-item">
                <div className="file-line">
                  <button
                    type="button"
                    className="file-row file-file"
                    title={entry.path}
                    onClick={() => void tree.previewFile(entry.path)}
                  >
                    <span className="file-name">{entry.path}</span>
                  </button>
                  <RowActions
                    path={entry.path}
                    isDir={entry.isDir}
                    cwd={cwd}
                    onMention={onMention}
                  />
                </div>
              </li>
            ))}
          </ul>
        ) : (
          <Directory tree={tree} path="" depth={0} cwd={cwd} onMention={onMention} />
        )}
      </div>

    </section>
  );
}

/** The parent directory of a path, exported for the tree's tests. */
export { parentOf };

/** A message for a file request that failed. */
export { describe as describeFileError };

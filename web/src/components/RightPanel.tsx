/**
 * The right-hand panel: the file preview, a Git diff, and the terminal, as tabs.
 *
 * Both are read-heavy surfaces — a source file, a shell — and both were cramped
 * in the sidebar and under the chat. They share the right half of the screen the
 * way pi-web does it: a tab strip over a pane that has the full window height.
 *
 * A tab's content stays mounted while another tab is in front: a terminal that
 * unmounted when you looked at a file would be a shell that died when you turned
 * the page. Inactive panes are hidden, not removed.
 */

import { useEffect, useRef, useState, type ReactNode } from "react";

import { Preview } from "@/components/FilePanel";
import { DiffPanel } from "@/components/GitPanel";
import { TerminalPanel } from "@/components/TerminalPanel";
import { MarkdownBody } from "@/components/MarkdownBody";
import { highlight, isHighlighted } from "@/lib/highlight";
import { resolveDocLink } from "@/lib/links";
import type { DocTab, FileTree } from "@/hooks/useFileTree";
import type { GitState } from "@/hooks/useGit";

/** Whether the file panel has something to show: a file, an error, or a load. */
function hasPreview(tree: FileTree): boolean {
  return Boolean(tree.preview || tree.previewError || tree.loadingPreview);
}

/** One linked document: the text of a file reached by following a link. */
function LinkedDoc({
  doc,
  onFollow,
}: {
  doc: DocTab;
  /**
   * Follow a link the document contains, resolved against this document.
   * Returns true when the link was a file of the project and is being opened.
   */
  onFollow: (from: string, href: string) => boolean;
}) {
  if (doc.loading) {
    return <p className="file-note">Loading…</p>;
  }
  if (doc.error) {
    return (
      <p className="file-note file-error" role="alert">
        {doc.error}
      </p>
    );
  }
  const file = doc.contents;
  if (!file) {
    return null;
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
  if (file.language === "markdown") {
    return (
      <div className="file-preview">
        <MarkdownBody
          text={text}
          onFollowLink={(href) => {
            // Only a link that names a file of this project is ours; an
            // external address is left to the browser's new tab.
            if (!resolveDocLink(doc.path, href)) {
              return false;
            }
            return onFollow(doc.path, href);
          }}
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

type Tab = {
  id: string;
  label: string;
  title: string;
  /**
   * The label of the tab's own close button, or `null` when the pane closes
   * itself. The terminal's header already carries a close button, and two
   * buttons with one name would be two ways to ask the same question.
   */
  close: string | null;
  onClose: () => void;
  content: ReactNode;
};

export function RightPanel({
  tree,
  git,
  terminalCwd,
  terminalOpen,
  onCloseTerminal,
  width,
}: {
  tree: FileTree;
  /**
   * The Git state, whose selected file opens as a diff tab. A build without
   * Git passes a state whose `selected` never becomes a path, so no tab is
   * added.
   */
  git?: GitState;
  /** The folder the terminal runs in. */
  terminalCwd: string;
  terminalOpen: boolean;
  onCloseTerminal: () => void;
  /** The width the user dragged the panel to, or `null` for the CSS default. */
  width?: number | null;
}) {
  const previewOpen = hasPreview(tree);
  const docPaths = tree.docs.map((doc) => doc.path).join("\u0000");
  const diffPath = git?.selected ?? null;
  const [active, setActive] = useState<string | null>(null);
  const previous = useRef({ previewOpen, terminalOpen, docPaths, diffPath });

  // Follow a link from any document the panel shows: the preview itself or one
  // of the documents a link opened. Returns whether the link named a file of
  // this project, which is what decides between the panel and a browser tab.
  const followLink = (from: string, href: string): boolean => {
    const path = resolveDocLink(from, href);
    if (!path) {
      return false;
    }
    void tree.openLinkedFile(from, href);
    // A link to a document whose tab is already open brings that tab forward
    // rather than adding a second one.
    setActive(`doc:${path}`);
    return true;
  };

  // Opening something brings its tab to the front: a click on a file must show
  // the file, a link must show what it points at, and "Terminal" must show the
  // shell.
  useEffect(() => {
    const before = previous.current;
    if (previewOpen && !before.previewOpen) {
      setActive("preview");
    } else if (terminalOpen && !before.terminalOpen) {
      setActive("terminal");
    } else if (diffPath && diffPath !== before.diffPath) {
      setActive("diff");
    } else if (docPaths && docPaths !== before.docPaths) {
      // The newest document is the one the last link opened.
      const newest = docPaths.split("\u0000").pop();
      if (newest) {
        setActive(`doc:${newest}`);
      }
    }
    previous.current = { previewOpen, terminalOpen, docPaths, diffPath };
  }, [previewOpen, terminalOpen, docPaths, diffPath]);

  const tabs: Tab[] = [];
  if (previewOpen) {
    tabs.push({
      id: "preview",
      label: tree.preview?.path ?? "preview",
      title: tree.preview?.path ?? "preview",
      close: "Close",
      onClose: tree.closePreview,
      // The preview names the document it is showing, so the link resolves
      // against that path rather than a second guess at it.
      content: <Preview tree={tree} onFollowLink={followLink} />,
    });
  }
  for (const doc of tree.docs) {
    tabs.push({
      id: `doc:${doc.path}`,
      label: doc.path,
      title: doc.path,
      close: "Close",
      onClose: () => tree.closeDoc(doc.path),
      content: <LinkedDoc doc={doc} onFollow={followLink} />,
    });
  }
  if (git && diffPath) {
    tabs.push({
      id: "diff",
      label: diffPath.split("/").filter(Boolean).pop() ?? diffPath,
      title: `Diff of ${diffPath}`,
      close: "Close",
      onClose: () => void git.select(null),
      content: <DiffPanel git={git} />,
    });
  }
  if (terminalOpen) {
    tabs.push({
      id: "terminal",
      label: "Terminal",
      title: `Terminal in ${terminalCwd}`,
      close: null,
      onClose: onCloseTerminal,
      content: <TerminalPanel cwd={terminalCwd} onClose={onCloseTerminal} />,
    });
  }

  // A tab that was closed leaves no active choice behind, so the next one in
  // line is shown instead of an empty pane.
  const current = tabs.find((tab) => tab.id === active) ?? tabs[tabs.length - 1];

  if (tabs.length === 0) {
    return null;
  }

  return (
    <aside
      className="right-panel"
      aria-label="Panel"
      style={width ? { width: `${width}px` } : undefined}
    >
      <div className="right-panel-tabs" role="tablist">
        {tabs.map((tab) => (
          <div
            key={tab.id}
            className={tab.id === current?.id ? "right-tab active" : "right-tab"}
          >
            <button
              type="button"
              role="tab"
              aria-selected={tab.id === current?.id}
              className="right-tab-label"
              title={tab.title}
              onClick={() => setActive(tab.id)}
            >
              {tab.label}
            </button>
            {tab.close ? (
              <button
                type="button"
                className="right-tab-close"
                aria-label={tab.close}
                title="Close"
                onClick={tab.onClose}
              >
                ×
              </button>
            ) : null}
          </div>
        ))}
      </div>

      <div className="right-panel-body">
        {tabs.map((tab) => (
          <div
            key={tab.id}
            role="tabpanel"
            aria-label={tab.title}
            className="right-pane"
            hidden={tab.id !== current?.id}
          >
            {tab.content}
          </div>
        ))}
      </div>
    </aside>
  );
}

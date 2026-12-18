/**
 * The right-hand panel: the file preview and the terminal, as tabs.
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
import { TerminalPanel } from "@/components/TerminalPanel";
import type { FileTree } from "@/hooks/useFileTree";

/** Whether the file panel has something to show: a file, an error, or a load. */
function hasPreview(tree: FileTree): boolean {
  return Boolean(tree.preview || tree.previewError || tree.loadingPreview);
}

type Tab = {
  id: "preview" | "terminal";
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
  terminalCwd,
  terminalOpen,
  onCloseTerminal,
  width,
}: {
  tree: FileTree;
  /** The folder the terminal runs in. */
  terminalCwd: string;
  terminalOpen: boolean;
  onCloseTerminal: () => void;
  /** The width the user dragged the panel to, or `null` for the CSS default. */
  width?: number | null;
}) {
  const previewOpen = hasPreview(tree);
  const [active, setActive] = useState<string | null>(null);
  const previous = useRef({ previewOpen, terminalOpen });

  // Opening something brings its tab to the front: a click on a file must show
  // the file, and a click on "Terminal" must show the shell.
  useEffect(() => {
    const before = previous.current;
    if (previewOpen && !before.previewOpen) {
      setActive("preview");
    } else if (terminalOpen && !before.terminalOpen) {
      setActive("terminal");
    }
    previous.current = { previewOpen, terminalOpen };
  }, [previewOpen, terminalOpen]);

  const tabs: Tab[] = [];
  if (previewOpen) {
    tabs.push({
      id: "preview",
      label: tree.preview?.path ?? "preview",
      title: tree.preview?.path ?? "preview",
      close: "Close",
      onClose: tree.closePreview,
      content: <Preview tree={tree} />,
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

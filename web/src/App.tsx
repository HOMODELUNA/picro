/**
 * The page: one chat column over one session.
 *
 * The working directory comes from the server, because the browser cannot know
 * where picro was started. Until it arrives the composer is disabled, which is
 * why the page renders a loading state rather than an empty chat.
 */

import { useEffect, useRef, useState } from "react";

import { ChatWindow } from "@/components/ChatWindow";
import { ContextGauge } from "@/components/ContextGauge";
import { FilePanel } from "@/components/FilePanel";
import { GitPanel } from "@/components/GitPanel";
import { RightPanel } from "@/components/RightPanel";
import { Splitter } from "@/components/Splitter";
import { UnknownPage, UnsupportedPage } from "@/components/UnsupportedPage";
import { SessionSidebar } from "@/components/SessionSidebar";
import { useAgentSession } from "@/hooks/useAgentSession";
import { useAppearance } from "@/hooks/useAppearance";
import { useCapabilities } from "@/hooks/useCapabilities";
import { useDraft } from "@/hooks/useDraft";
import { useFileTree } from "@/hooks/useFileTree";
import { useGit } from "@/hooks/useGit";
import {
  clampGitHeight,
  clampRightWidth,
  clampSessionsHeight,
  defaultGitHeight,
  defaultRightWidth,
  defaultSessionsHeight,
  useElementHeight,
  useLayoutSizes,
  useViewport,
} from "@/hooks/useLayout";
import { usePreferences } from "@/hooks/usePreferences";
import { useProject } from "@/hooks/useProject";
import { useSessionSettings } from "@/hooks/useSessionSettings";
import { useSessionCatalog } from "@/hooks/useSessionCatalog";
import { missingRouteFor } from "@/lib/capabilities";
import { atMention } from "@/lib/mention";
import { isChatPath, replaceSessionPath, sessionIdFromPath } from "@/lib/router";

type Health = {
  status: string;
  version: string;
  webui: boolean;
  cwd?: string;
};

export default function App() {
  const [initial] = useState(() => sessionIdFromPath(window.location.pathname));
  const [cwd, setCwd] = useState<string | null>(null);
  const [health, setHealth] = useState<Health | null>(null);
  const [error, setError] = useState<string | null>(null);

  // The server tells the page where it runs; a session is opened there.
  useEffect(() => {
    let active = true;
    fetch("/healthz")
      .then((response) => {
        if (!response.ok) {
          throw new Error(`the server answered HTTP ${response.status}`);
        }
        return response.json() as Promise<Health>;
      })
      .then((value) => {
        if (!active) {
          return;
        }
        setHealth(value);
        // A build without a `cwd` field still works: an empty string asks the
        // server for its own working directory.
        setCwd(value.cwd ?? "");
      })
      .catch((reason: unknown) => {
        if (active) {
          setError(reason instanceof Error ? reason.message : String(reason));
        }
      });
    return () => {
      active = false;
    };
  }, []);

  if (error) {
    return (
      <main className="gate">
        <h1>picro is not reachable</h1>
        <p>{error}</p>
        <p className="gate-hint">
          Start it with <code>picro --mode http --webui-assets web/dist</code> and reload.
        </p>
      </main>
    );
  }

  if (cwd === null) {
    return (
      <main className="gate">
        <h1>Connecting to picro…</h1>
      </main>
    );
  }

  return <Content cwd={cwd} initialSession={initial} version={health?.version ?? null} />;
}

/**
 * Send a URL to the page that answers it.
 *
 * The chat view is the only implemented page, so anything else is either a
 * feature this build lacks or an address that means nothing. Both are handled
 * before a session is opened, so a mistyped URL cannot start a turn.
 */
function Content({
  cwd,
  initialSession,
  version,
}: {
  cwd: string;
  initialSession: string | null;
  version: string | null;
}) {
  const [path, setPath] = useState(() => window.location.pathname);
  const capabilities = useCapabilities();

  // A back button or a typed URL changes the path without a reload.
  useEffect(() => {
    const onPop = () => setPath(window.location.pathname);
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const back = () => {
    window.history.pushState(null, "", "/");
    setPath("/");
  };

  if (isChatPath(path)) {
    return (
      <Shell
        cwd={cwd}
        initialSession={initialSession}
        version={version}
        path={path}
      />
    );
  }

  const missing = missingRouteFor(path);
  if (missing) {
    return (
      <UnsupportedPage
        capability={missing}
        product={capabilities.product}
        onBack={back}
      />
    );
  }

  return <UnknownPage path={path} onBack={back} />;
}

/**
 * The session lives below the gate so the hook is only created once the working
 * directory is known: a session id cannot be requested before that.
 */
function Shell({
  cwd,
  initialSession,
  version,
  path,
}: {
  cwd: string;
  initialSession: string | null;
  version: string | null;
  /** The URL this view is rendering, which a popstate can change. */
  path: string;
}) {
  // `undefined` means "follow whatever the hook opened", which is how a session
  // created by the first prompt reaches the URL. `null` is an explicit "New":
  // the next prompt must create a session rather than reopen the last one.
  const [active, setActive] = useState<string | null | undefined>(
    sessionIdFromPath(path) ?? initialSession,
  );
  /**
   * The session id the user clicked *away* from by pressing New.
   *
   * The hook keeps reporting the old id for a render or two after `active` is
   * cleared, because clearing it is a state update of its own. Adopting that id
   * would undo the click, so it is remembered here and ignored until a prompt
   * creates a genuinely new session — the same rule pi-web applies with its
   * draft key (`activeNewSessionDraftKeyRef`): a new session is adopted only
   * once it exists.
   */
  const leftBehind = useRef<string | null>(null);
  const catalog = useSessionCatalog();
  // The folder a new session starts in; the trust decision belongs to it.
  const project = useProject(cwd);
  const session = useAgentSession({ cwd: project.cwd, sessionId: active ?? null });
  // Model, thinking, and tools are the session's own state, read from the server.
  const settings = useSessionSettings(session.sessionId);
  // Appearance lives in the browser; the server defaults are read from picro's
  // own settings file, and the panel offers only keys picro implements.
  const appearance = useAppearance();
  const preferences = usePreferences(settings.levels, settings.tools?.available ?? []);
  const capabilities = useCapabilities();
  // The composer's draft lives here, above both columns, so a file panel can
  // write a mention into it.
  const box = useDraft();
  // The tree follows the folder; a build without the file explorer never mounts it.
  const files = useFileTree(project.cwd, capabilities.supports("files"));
  // Git is read-only here: the branch, the changes, and the worktrees of the
  // folder the page is showing, re-read when the folder changes.
  const gitEnabled = capabilities.supports("git");
  const git = useGit(project.cwd, gitEnabled);
  // The dragged pane sizes live in the browser, like the appearance: which pane
  // deserves the room depends on the window, not on the project.
  const layout = useLayoutSizes();
  const viewport = useViewport();
  // The terminal is a tab of the right panel, opened on request and bound to
  // the project the page is showing.
  const [terminalOpen, setTerminalOpen] = useState(false);
  const terminalEnabled = capabilities.supports("terminal");
  useEffect(() => {
    if (!terminalEnabled) {
      setTerminalOpen(false);
    }
  }, [terminalEnabled]);

  // The address bar follows the open session, so a refresh reopens the same one.
  // `active` is the choice: a session id, or `null` for a fresh one. The hook's
  // own id fills in while the first prompt is still creating the session.
  useEffect(() => {
    replaceSessionPath(active === undefined ? session.sessionId : active);
  }, [active, session.sessionId]);

  // Opening a session from the sidebar switches the hook to it; starting a new
  // one clears the id, which makes the next prompt create a session.
  const open = (id: string) => {
    leftBehind.current = null;
    setActive(id);
  };
  const startNew = () => {
    // Remember what the hook still reports, so the adopt effect below does not
    // read the previous session back in as if a prompt had created it.
    leftBehind.current = session.sessionId;
    setActive(null);
    // A fresh session is a fresh composer: the caret goes there, as it does in
    // pi-web after its New button.
    box.focus();
  };

  // A session created by the first prompt also becomes the active one, and the
  // sidebar has to show it without waiting for its next poll.
  //
  // Only a session the hook opened *itself* is adopted here. While a switch to
  // another session is in flight, `active` already names the session the user
  // chose and `session.sessionId` still names the previous one; adopting that
  // stale id would send `active` back where it came from, which is what made a
  // click on one session bounce between two of them forever — re-subscribing to
  // the event stream and re-reading history on every bounce.
  useEffect(() => {
    if (!session.sessionId || session.sessionId === active) {
      return;
    }
    // A concrete id in `active` is the session the user chose, and a differing
    // `session.sessionId` only means the hook is still switching to it: there is
    // nothing to adopt. `undefined` ("follow the hook") and `null` (a new
    // session that has just been created) are the cases where the hook's own id
    // is the answer.
    if (typeof active === "string") {
      return;
    }
    // After "New", the hook keeps reporting the session the user left until the
    // first prompt creates a new one; adopting it would put the old session
    // back and the click would look like it did nothing.
    if (leftBehind.current && session.sessionId === leftBehind.current) {
      return;
    }
    leftBehind.current = null;
    setActive(session.sessionId);
    catalog.refresh();
  }, [session.sessionId, active, catalog]);

  // Put a file reference in the composer, wherever the gesture came from: the
  // tree's `@` button, or the same button in the preview's status bar.
  const mentionFile = (path: string, isDir: boolean) => {
    // The mention carries its own trailing space, so two references in a row are
    // two tokens. The box then takes the keyboard, which is what makes the
    // button usable without a second click.
    box.insert(atMention(path, isDir));
    box.focus();
  };

  const filesEnabled = capabilities.supports("files");
  const rightOpen =
    Boolean(files.preview || files.previewError || files.loadingPreview) ||
    Boolean(gitEnabled && git.selected) ||
    (terminalOpen && terminalEnabled);
  // The left column stacks up to three panes. The file tree takes what the
  // sessions and the Git panel leave, so each dragged height is clamped against
  // the other one's height — the CSS default until the user drags it — and a
  // build without Git reserves nothing for a panel it does not show.
  const [gitRef, measuredGit] = useElementHeight<HTMLElement>();
  const storedSessions = layout.sessionsHeight ?? defaultSessionsHeight(viewport.height);
  const storedGit = layout.gitHeight ?? measuredGit ?? defaultGitHeight(viewport.height);
  const reservedGit = gitEnabled ? storedGit : 0;
  const sessionsHeight =
    layout.sessionsHeight === null
      ? null
      : clampSessionsHeight(layout.sessionsHeight, viewport.height, reservedGit);
  const gitHeight =
    layout.gitHeight === null
      ? null
      : clampGitHeight(layout.gitHeight, viewport.height, storedSessions);
  const rightWidth =
    layout.rightWidth === null ? null : clampRightWidth(layout.rightWidth, viewport.width);

  // The dividers. Each drag is a delta from where the handle was, clamped so
  // no pane can be dragged to nothing or push the chat off screen; the keyboard
  // moves the same handle by whole steps. The stored sizes are clamped again on
  // render, so a window that shrank cannot leave a pane off screen.
  const dragSessions = (value: number) => {
    layout.setSessionsHeight(
      clampSessionsHeight(value, viewport.height, reservedGit),
    );
  };
  const dragGit = (value: number) => {
    layout.setGitHeight(clampGitHeight(value, viewport.height, storedSessions));
  };
  const dragRight = (value: number) => {
    layout.setRightWidth(clampRightWidth(value, viewport.width));
  };
  // The Git divider is the file tree's bottom edge, so its position along the
  // column is what the tree takes: the window less the Git pane, the way the
  // right divider sits at the chat's edge rather than the panel's.
  const gitPane = gitHeight ?? storedGit;
  const gitDivider = viewport.height - gitPane;

  return (
    <div className="layout">
      {/* One column on the left: the sessions above, the project's files below. */}
      <aside className="sidebar" aria-label="Sessions and files">
        <SessionSidebar
          projects={catalog.projects}
          broken={catalog.broken}
          error={catalog.error}
          loading={catalog.loading}
          activeId={session.sessionId}
          onNew={startNew}
          onOpen={open}
          deleting={catalog.deleting}
          deleteError={catalog.deleteError}
          onDismissDeleteError={catalog.clearDeleteError}
          onDelete={(id) => {
            // Deleting the session on screen leaves the page pointing at it:
            // a new session is the honest next view, and the deleted id must
            // not stay in the URL for a reload to fail on.
            if (id === session.sessionId) {
              startNew();
            }
            return catalog.remove(id);
          }}
          height={sessionsHeight}
        />
        {filesEnabled ? (
          <Splitter
            axis="horizontal"
            label="Resize the session list and the file tree"
            position={sessionsHeight ?? defaultSessionsHeight(viewport.height)}
            min={0}
            max={viewport.height}
            onMove={dragSessions}
            onStep={(delta) =>
              dragSessions((sessionsHeight ?? defaultSessionsHeight(viewport.height)) + delta)
            }
            onEdge={(edge) =>
              dragSessions(edge === "start" ? 0 : viewport.height)
            }
          />
        ) : null}
        {filesEnabled ? (
          <FilePanel
            tree={files}
            cwd={project.cwd}
            onMention={mentionFile}
          />
        ) : null}
        {gitEnabled ? (
          <Splitter
            axis="horizontal"
            label="Resize the file tree and the Git panel"
            position={gitDivider}
            min={0}
            max={viewport.height}
            onMove={(value) => dragGit(viewport.height - value)}
            onStep={(delta) => dragGit(gitPane - delta)}
            onEdge={(edge) => dragGit(edge === "start" ? viewport.height : 0)}
          />
        ) : null}
        {gitEnabled ? <GitPanel git={git} height={gitHeight} ref={gitRef} /> : null}
      </aside>
      <div className="app">
        <ChatWindow
          session={session}
          settings={settings}
          project={project}
          preferences={preferences}
          appearance={appearance}
          draft={box}
        />
        <footer className="app-foot">
          <span className="app-foot-meta">
            {version ? `picro ${version}` : "picro"}
            {cwd ? ` · ${cwd}` : ""}
          </span>
          {/* The context gauge sits beside the working path: both answer "where
              am I and how much room is left". */}
          <ContextGauge usage={session.state?.contextUsage} />
          {terminalEnabled ? (
            <button
              type="button"
              className="terminal-toggle"
              aria-pressed={terminalOpen}
              onClick={() => setTerminalOpen((open) => !open)}
            >
              Terminal
            </button>
          ) : null}
        </footer>
      </div>
      {/* The right half: the file being previewed and the shell, as tabs. */}
      {rightOpen ? (
        <Splitter
          axis="vertical"
          label="Resize the chat and the panel"
          // The divider is the chat's right edge, so its position is the chat's
          // width; the panel takes what is left of the window.
          position={viewport.width - (rightWidth ?? defaultRightWidth(viewport.width))}
          min={0}
          max={viewport.width}
          onMove={(value) => dragRight(viewport.width - value)}
          onStep={(delta) => dragRight((rightWidth ?? defaultRightWidth(viewport.width)) - delta)}
          onEdge={(edge) => dragRight(edge === "start" ? viewport.width : 0)}
        />
      ) : null}
      <RightPanel
        tree={files}
        cwd={project.cwd}
        onMention={mentionFile}
        git={gitEnabled ? git : undefined}
        terminalCwd={project.cwd}
        terminalOpen={terminalOpen && terminalEnabled}
        onCloseTerminal={() => setTerminalOpen(false)}
        width={rightWidth}
      />
    </div>
  );
}

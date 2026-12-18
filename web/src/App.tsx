/**
 * The page: one chat column over one session.
 *
 * The working directory comes from the server, because the browser cannot know
 * where picro was started. Until it arrives the composer is disabled, which is
 * why the page renders a loading state rather than an empty chat.
 */

import { useEffect, useRef, useState } from "react";

import { ChatWindow } from "@/components/ChatWindow";
import { FilePanel } from "@/components/FilePanel";
import { RightPanel } from "@/components/RightPanel";
import { UnknownPage, UnsupportedPage } from "@/components/UnsupportedPage";
import { SessionSidebar } from "@/components/SessionSidebar";
import { useAgentSession } from "@/hooks/useAgentSession";
import { useAppearance } from "@/hooks/useAppearance";
import { useCapabilities } from "@/hooks/useCapabilities";
import { useFileTree } from "@/hooks/useFileTree";
import { usePreferences } from "@/hooks/usePreferences";
import { useProject } from "@/hooks/useProject";
import { useSessionSettings } from "@/hooks/useSessionSettings";
import { useSessionCatalog } from "@/hooks/useSessionCatalog";
import { missingRouteFor } from "@/lib/capabilities";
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
  const fresh = useRef(false);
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
  // The tree follows the folder; a build without the file explorer never mounts it.
  const files = useFileTree(project.cwd, capabilities.supports("files"));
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
  const open = (id: string) => setActive(id);
  const startNew = () => {
    fresh.current = true;
    setActive(null);
  };

  // A session created by the first prompt also becomes the active one, and the
  // sidebar has to show it without waiting for its next poll.
  useEffect(() => {
    if (!session.sessionId || session.sessionId === active) {
      return;
    }
    // A session the first prompt created becomes the open one, unless the user
    // just asked for a new session and it has not been created yet.
    if (fresh.current && !session.transcript.messages.length && !session.running) {
      return;
    }
    fresh.current = false;
    setActive(session.sessionId);
    catalog.refresh();
  }, [session.sessionId, active, catalog, session.transcript.messages.length, session.running]);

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
        />
        {capabilities.supports("files") ? <FilePanel tree={files} /> : null}
      </aside>
      <div className="app">
        <ChatWindow
          session={session}
          settings={settings}
          project={project}
          preferences={preferences}
          appearance={appearance}
        />
        <footer className="app-foot">
          <span className="app-foot-meta">
            {version ? `picro ${version}` : "picro"}
            {cwd ? ` · ${cwd}` : ""}
          </span>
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
      <RightPanel
        tree={files}
        terminalCwd={project.cwd}
        terminalOpen={terminalOpen && terminalEnabled}
        onCloseTerminal={() => setTerminalOpen(false)}
      />
    </div>
  );
}

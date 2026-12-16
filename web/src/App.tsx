/**
 * The page: one chat column over one session.
 *
 * The working directory comes from the server, because the browser cannot know
 * where picro was started. Until it arrives the composer is disabled, which is
 * why the page renders a loading state rather than an empty chat.
 */

import { useEffect, useState } from "react";

import { ChatWindow } from "@/components/ChatWindow";
import { useAgentSession } from "@/hooks/useAgentSession";
import { replaceSessionPath, sessionIdFromPath } from "@/lib/router";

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

  return <Shell cwd={cwd} initialSession={initial} version={health?.version ?? null} />;
}

/**
 * The session lives below the gate so the hook is only created once the working
 * directory is known: a session id cannot be requested before that.
 */
function Shell({
  cwd,
  initialSession,
  version,
}: {
  cwd: string;
  initialSession: string | null;
  version: string | null;
}) {
  const session = useAgentSession({ cwd, sessionId: initialSession });

  // The address bar follows the session, so a refresh reopens the same one.
  useEffect(() => {
    replaceSessionPath(session.sessionId);
  }, [session.sessionId]);

  return (
    <div className="app">
      <ChatWindow session={session} />
      <footer className="app-foot">
        {version ? `picro ${version}` : "picro"}
        {cwd ? ` · ${cwd}` : ""}
      </footer>
    </div>
  );
}

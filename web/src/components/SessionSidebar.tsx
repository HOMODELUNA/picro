/**
 * The sessions half of the left column.
 *
 * Sessions are grouped by project because that is how a user thinks about them:
 * "the work I did in this repo", not "the files in a directory". A running
 * session is marked, since a session can be streaming while the page shows a
 * different one.
 *
 * The column holds two halves — sessions above, the project's files below — so
 * this is a section rather than an `<aside>` of its own: the aside is the column.
 */

import type { BrokenSession, ProjectGroup, SessionInfo } from "@/api/types";

/** The last path component of a project, for the group heading. */
export function projectLabel(cwd: string): string {
  const parts = cwd.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? cwd;
}

/** One line naming a session: its name, else its first message, else its id. */
export function sessionLabel(session: SessionInfo): string {
  const name = session.name?.trim();
  if (name) {
    return name;
  }
  const first = session.firstMessage?.trim();
  if (first) {
    return first;
  }
  return session.messageCount > 0 ? "(untitled session)" : "New session";
}

/** A session's age, in the shortest form that is still useful. */
export function relativeTime(modified: string, now = Date.now()): string {
  const at = Date.parse(modified);
  if (Number.isNaN(at)) {
    return "";
  }
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  if (seconds < 60) {
    return "just now";
  }
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) {
    return `${minutes}m ago`;
  }
  const hours = Math.round(minutes / 60);
  if (hours < 24) {
    return `${hours}h ago`;
  }
  const days = Math.round(hours / 24);
  if (days < 30) {
    return `${days}d ago`;
  }
  return new Date(at).toLocaleDateString();
}

export function SessionSidebar({
  projects,
  broken,
  error,
  loading,
  activeId,
  onNew,
  onOpen,
  height,
}: {
  projects: ProjectGroup[];
  broken: BrokenSession[];
  error: string | null;
  loading: boolean;
  activeId: string | null;
  onNew: () => void;
  onOpen: (id: string) => void;
  /** The height the user dragged this half to, or `null` for the CSS default. */
  height?: number | null;
}) {
  const empty = projects.length === 0;

  return (
    <section
      className="sidebar-sessions"
      aria-label="Sessions"
      style={height ? { height: `${height}px` } : undefined}
    >
      <div className="sidebar-head">
        <h2>Sessions</h2>
        <button type="button" className="new-session" onClick={onNew}>
          New
        </button>
      </div>

      {error ? (
        <p className="sidebar-note sidebar-error" role="alert">
          {error}
        </p>
      ) : null}

      {loading && empty ? <p className="sidebar-note">Loading sessions…</p> : null}
      {!loading && empty && !error ? (
        <p className="sidebar-note">
          No sessions yet. Send a message and it appears here; sessions from the
          picro terminal and from pi are listed too.
        </p>
      ) : null}

      <nav className="sidebar-list">
        {projects.map((project) => (
          <div key={project.cwd} className="project">
            <h3 className="project-name" title={project.cwd}>
              {projectLabel(project.cwd)}
            </h3>
            <ul>
              {project.sessions.map((session) => (
                <li key={session.id}>
                  <button
                    type="button"
                    className={session.id === activeId ? "session active" : "session"}
                    onClick={() => onOpen(session.id)}
                    title={sessionLabel(session)}
                  >
                    <span className="session-label">{sessionLabel(session)}</span>
                    <span className="session-meta">
                      {session.running ? (
                        <span className="session-running" aria-label="running" />
                      ) : null}
                      {relativeTime(session.modified)}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ))}
      </nav>

      {broken.length > 0 ? (
        <details className="sidebar-broken">
          <summary>
            {broken.length} session {broken.length === 1 ? "file" : "files"} could not be read
          </summary>
          <ul>
            {broken.map((item) => (
              <li key={item.path} title={item.path}>
                {item.path.split("/").pop()}: {item.error}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </section>
  );
}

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
 *
 * Hovering a row offers a delete button. Deleting is deliberate: the button
 * turns the row into a confirmation — the question and two buttons, with Cancel
 * focused so a stray Enter cancels rather than deletes — and only the confirm
 * asks the server. A session running a turn is not offered the button at all,
 * because the server would refuse it and the row would look broken.
 */

import { useEffect, useRef, useState } from "react";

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

/** The row's own delete button, or the question it turns into. */
function DeleteControl({
  session,
  confirming,
  deleting,
  onAsk,
  onConfirm,
  onCancel,
}: {
  session: SessionInfo;
  confirming: boolean;
  /** This row's delete request is in flight. */
  deleting: boolean;
  onAsk: () => void;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const cancel = useRef<HTMLButtonElement | null>(null);

  // Cancel takes the keyboard when the question appears, so Enter cancels
  // instead of deleting: a confirmation that defaults to "yes" is not one.
  useEffect(() => {
    if (confirming) {
      cancel.current?.focus();
    }
  }, [confirming]);

  if (!confirming) {
    return (
      <button
        type="button"
        className="session-delete"
        aria-label={`Delete ${sessionLabel(session)}`}
        title="Delete this session"
        onClick={(event) => {
          event.stopPropagation();
          onAsk();
        }}
      >
        ×
      </button>
    );
  }

  return (
    <div
      className="session-confirm"
      role="group"
      aria-label={`Delete ${sessionLabel(session)}?`}
      onClick={(event) => event.stopPropagation()}
    >
      <span className="session-confirm-text">Delete this session?</span>
      <button
        type="button"
        className="session-confirm-cancel"
        ref={cancel}
        onClick={onCancel}
      >
        Cancel
      </button>
      <button
        type="button"
        className="session-confirm-delete"
        disabled={deleting}
        onClick={onConfirm}
      >
        {deleting ? "Deleting…" : "Delete"}
      </button>
    </div>
  );
}

export function SessionSidebar({
  projects,
  broken,
  error,
  loading,
  activeId,
  onNew,
  onOpen,
  onDelete,
  deleting = null,
  deleteError = null,
  onDismissDeleteError,
  height,
}: {
  projects: ProjectGroup[];
  broken: BrokenSession[];
  error: string | null;
  loading: boolean;
  activeId: string | null;
  onNew: () => void;
  onOpen: (id: string) => void;
  onDelete?: (id: string) => Promise<boolean> | void;
  /** The session whose delete request is in flight. */
  deleting?: string | null;
  /** The server refused a delete; the reason is shown, not invented. */
  deleteError?: string | null;
  onDismissDeleteError?: () => void;
  /** The height the user dragged this half to, or `null` for the CSS default. */
  height?: number | null;
}) {
  const empty = projects.length === 0;
  // The session whose confirmation is open. One at a time: two questions on
  // screen would make Enter's meaning depend on which row was clicked last.
  const [confirming, setConfirming] = useState<string | null>(null);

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

      {deleteError ? (
        <div className="banner banner-error" role="alert">
          <span>{deleteError}</span>
          {onDismissDeleteError ? (
            <button type="button" onClick={onDismissDeleteError}>
              Dismiss
            </button>
          ) : null}
        </div>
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
              {project.sessions.map((session) => {
                const asking = confirming === session.id;
                return (
                  <li
                    key={session.id}
                    className={asking ? "session-row confirming" : "session-row"}
                  >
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
                    {/* A running session cannot be deleted (the server would
                        refuse it), so the button is not offered at all. */}
                    {onDelete && !session.running ? (
                      <DeleteControl
                        session={session}
                        confirming={asking}
                        deleting={deleting === session.id}
                        onAsk={() => setConfirming(session.id)}
                        onCancel={() => setConfirming(null)}
                        onConfirm={() => {
                          setConfirming(null);
                          void onDelete(session.id);
                        }}
                      />
                    ) : null}
                  </li>
                );
              })}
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

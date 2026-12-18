/**
 * URL state, replacing `next/navigation`.
 *
 * pi-web keeps the open session in the path (`/sessions/<id>`). The same layout
 * works with the History API and keeps a refresh on the same session, which is
 * the behaviour ticket 04 requires. There is no router dependency: one route and
 * one optional parameter do not need one.
 */

const SESSION_PREFIX = "/sessions/";

/** The session id in a path, or `null` for the new-session page. */
export function sessionIdFromPath(pathname: string): string | null {
  if (!pathname.startsWith(SESSION_PREFIX)) {
    return null;
  }
  const id = pathname.slice(SESSION_PREFIX.length).split("/")[0];
  return id ? decodeURIComponent(id) : null;
}

/** The path for a session. */
export function pathForSession(id: string | null): string {
  return id ? `${SESSION_PREFIX}${encodeURIComponent(id)}` : "/";
}

/** Whether a path belongs to the chat view rather than another page. */
export function isChatPath(pathname: string): boolean {
  return sessionIdFromPath(pathname) !== null || pathname === "/";
}

/**
 * Keep the address bar in step with the open session without reloading.
 *
 * `replaceState` rather than `pushState`: opening a session is a consequence of
 * sending a message, not a navigation the user would want to undo one entry at
 * a time.
 */
export function replaceSessionPath(id: string | null): void {
  const path = pathForSession(id);
  if (window.location.pathname !== path) {
    window.history.replaceState(null, "", path);
  }
}

/**
 * The session catalog, as the sidebar reads it.
 *
 * The list is polled rather than pushed: a session file can be written by the
 * picro TUI, by `pi`, or by another tab, and none of those is an event this page
 * receives. A poll that compares `sessionListVersion` costs one directory scan
 * on the server and no re-render here when nothing changed.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { deleteSession, readCatalog } from "@/api/client";
import type { BrokenSession, ProjectGroup, SessionInfo } from "@/api/types";
import { describe } from "@/hooks/useAgentSession";

/** How often the catalog is re-read while the page is visible. */
const POLL_MS = 5000;

export type Catalog = {
  projects: ProjectGroup[];
  broken: BrokenSession[];
  /** A request failed; the sidebar shows why instead of an empty list. */
  error: string | null;
  /** The first read has not finished yet. */
  loading: boolean;
  /** The session whose delete request is in flight, for a disabled row. */
  deleting: string | null;
  /** A delete failed; the sidebar shows the server's reason. */
  deleteError: string | null;
  refresh: () => void;
  /** Delete one session; resolves true when the server confirmed it. */
  remove: (id: string) => Promise<boolean>;
  clearDeleteError: () => void;
};

/** Group sessions by project, newest first, in one pass. */
export function groupSessions(sessions: SessionInfo[]): ProjectGroup[] {
  const groups = new Map<string, SessionInfo[]>();
  for (const session of sessions) {
    const list = groups.get(session.cwd);
    if (list) {
      list.push(session);
    } else {
      groups.set(session.cwd, [session]);
    }
  }
  return [...groups.entries()].map(([cwd, list]) => ({ cwd, sessions: list }));
}

export function useSessionCatalog(): Catalog {
  const [projects, setProjects] = useState<ProjectGroup[]>([]);
  const [broken, setBroken] = useState<BrokenSession[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const version = useRef<string | null>(null);
  const mounted = useRef(true);

  const load = useCallback(async () => {
    try {
      const catalog = await readCatalog();
      if (!mounted.current) {
        return;
      }
      // Re-grouping on every poll would rebuild the tree for nothing; the
      // version is the server's own summary of whether anything moved.
      if (catalog.sessionListVersion !== version.current) {
        version.current = catalog.sessionListVersion;
        setProjects(groupSessions(catalog.sessions));
        setBroken(catalog.broken);
      }
      setError(null);
    } catch (cause) {
      if (mounted.current) {
        setError(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (mounted.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    void load();

    const timer = window.setInterval(() => {
      // A hidden tab has nothing to update, and polling it would keep the
      // server scanning for a page nobody is looking at.
      if (document.visibilityState === "visible") {
        void load();
      }
    }, POLL_MS);

    return () => {
      mounted.current = false;
      window.clearInterval(timer);
    };
  }, [load]);

  /**
   * Delete one session.
   *
   * The list is re-read afterwards whether or not the delete succeeded: a
   * refusal means the row is still there, and the version the server answers
   * with is what tells this page whether anything moved. The row is also dropped
   * from the local list right away, so a confirmed delete does not wait a poll
   * to disappear.
   */
  const remove = useCallback(
    async (id: string): Promise<boolean> => {
      setDeleting(id);
      setDeleteError(null);
      try {
        await deleteSession(id);
        setProjects((previous) =>
          previous
            .map((group) => ({
              ...group,
              sessions: group.sessions.filter((session) => session.id !== id),
            }))
            .filter((group) => group.sessions.length > 0),
        );
        // The version was computed before the delete, so the next load has to
        // treat its answer as new even if the count happens to match.
        version.current = null;
        await load();
        return true;
      } catch (cause) {
        setDeleteError(describe(cause));
        return false;
      } finally {
        setDeleting(null);
      }
    },
    [load],
  );

  const clearDeleteError = useCallback(() => setDeleteError(null), []);

  // The identity of this object matters: it is a dependency of effects that
  // refresh the catalog, and a fresh object every render would re-run them —
  // and with them a fetch — on every render of the page.
  const refresh = useCallback(() => void load(), [load]);
  return useMemo(
    () => ({
      projects,
      broken,
      error,
      loading,
      deleting,
      deleteError,
      refresh,
      remove,
      clearDeleteError,
    }),
    [
      projects,
      broken,
      error,
      loading,
      deleting,
      deleteError,
      refresh,
      remove,
      clearDeleteError,
    ],
  );
}

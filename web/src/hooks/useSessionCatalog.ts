/**
 * The session catalog, as the sidebar reads it.
 *
 * The list is polled rather than pushed: a session file can be written by the
 * picro TUI, by `pi`, or by another tab, and none of those is an event this page
 * receives. A poll that compares `sessionListVersion` costs one directory scan
 * on the server and no re-render here when nothing changed.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { readCatalog } from "@/api/client";
import type { BrokenSession, ProjectGroup, SessionInfo } from "@/api/types";

/** How often the catalog is re-read while the page is visible. */
const POLL_MS = 5000;

export type Catalog = {
  projects: ProjectGroup[];
  broken: BrokenSession[];
  /** A request failed; the sidebar shows why instead of an empty list. */
  error: string | null;
  /** The first read has not finished yet. */
  loading: boolean;
  refresh: () => void;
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

  // The identity of this object matters: it is a dependency of effects that
  // refresh the catalog, and a fresh object every render would re-run them —
  // and with them a fetch — on every render of the page.
  const refresh = useCallback(() => void load(), [load]);
  return useMemo(
    () => ({ projects, broken, error, loading, refresh }),
    [projects, broken, error, loading, refresh],
  );
}

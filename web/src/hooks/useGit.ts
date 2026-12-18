/**
 * The project's Git state: branch, changes, and worktrees.
 *
 * Both answers belong to a *folder*, not to a session, so both are re-read when
 * the project changes — a session that switches folder must show that folder's
 * branch, not the previous one's. Nothing here writes: this slice of the Web UI
 * reads Git, and every action that would change a repository stays in the
 * terminal or the shell.
 *
 * A folder that is not a repository is a normal answer, not an error:
 * `isGitRepository: false` turns the panel into one line of explanation, which
 * is what a user who opened a plain folder should see.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { readGitDiff, readGitStatus, readWorktrees } from "@/api/client";
import type { GitDiff, GitStatus, WorktreeList } from "@/api/types";
import { describe } from "@/hooks/useAgentSession";

export type GitState = {
  /** The folder these answers are about. */
  cwd: string;
  status: GitStatus | null;
  worktrees: WorktreeList | null;
  /** A status request failed; a non-repository is not a failure. */
  error: string | null;
  loading: boolean;
  /** The file whose patch is open, or `null`. */
  selected: string | null;
  diff: GitDiff | null;
  diffLoading: boolean;
  diffError: string | null;
  /** Re-read the status; the panel calls it on demand. */
  refresh: () => Promise<void>;
  /** Open one file's diff, or close the open one with `null`. */
  select: (path: string | null) => Promise<void>;
};

/**
 * Read and follow the Git state of `cwd`.
 *
 * `enabled` is false in a build without Git: a page that does not offer the
 * panel must not make a request for it either.
 */
export function useGit(cwd: string, enabled = true): GitState {
  const [status, setStatus] = useState<GitStatus | null>(null);
  const [worktrees, setWorktrees] = useState<WorktreeList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [diff, setDiff] = useState<GitDiff | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);
  const mounted = useRef(true);
  // Which status answer is the current one: a slow answer for the previous
  // folder must not overwrite the answer for the folder now shown.
  const generation = useRef(0);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const load = useCallback(async () => {
    if (!enabled || !cwd) {
      return;
    }
    const ticket = ++generation.current;
    setLoading(true);
    try {
      // The worktrees answer is optional for the panel: a failure there must
      // not hide the status, which is the part the panel is named for.
      const [nextStatus, nextWorktrees] = await Promise.all([
        readGitStatus(cwd),
        readWorktrees(cwd).catch(() => null),
      ]);
      if (!mounted.current || ticket !== generation.current) {
        return;
      }
      setStatus(nextStatus);
      setWorktrees(nextWorktrees);
      setError(null);
    } catch (cause) {
      if (mounted.current && ticket === generation.current) {
        setStatus(null);
        setWorktrees(null);
        setError(describe(cause));
      }
    } finally {
      if (mounted.current && ticket === generation.current) {
        setLoading(false);
      }
    }
  }, [cwd, enabled]);

  // A different folder is a different repository: the open diff and the old
  // branch belong to the folder that is no longer shown.
  useEffect(() => {
    setStatus(null);
    setWorktrees(null);
    setError(null);
    setSelected(null);
    setDiff(null);
    setDiffError(null);
    void load();
  }, [load]);

  const select = useCallback(
    async (path: string | null) => {
      setSelected(path);
      setDiff(null);
      setDiffError(null);
      if (!path) {
        return;
      }
      setDiffLoading(true);
      try {
        const answer = await readGitDiff(cwd, path);
        if (mounted.current) {
          setDiff(answer);
        }
      } catch (cause) {
        if (mounted.current) {
          setDiffError(describe(cause));
        }
      } finally {
        if (mounted.current) {
          setDiffLoading(false);
        }
      }
    },
    [cwd],
  );

  return {
    cwd,
    status,
    worktrees,
    error,
    loading,
    selected,
    diff,
    diffLoading,
    diffError,
    refresh: load,
    select,
  };
}

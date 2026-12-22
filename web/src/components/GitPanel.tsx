/**
 * The Git half of the left column: the branch, the changed files, and the
 * repository's worktrees.
 *
 * It is a view, not an editor: clicking a changed file opens its patch in the
 * right-hand panel, where it has the height a diff needs. Nothing here stages,
 * commits, or creates a worktree — that is what the terminal is for.
 *
 * A folder that is not a repository says so in one line. That is a normal answer
 * about a plain folder rather than a failure, so it is drawn as a note and not
 * as an error.
 */

import type { GitState } from "@/hooks/useGit";
import type { WorktreeList } from "@/api/types";
import type React from "react";

/** The badge letter and a human label for a change's status. */
const STATUS: Record<string, { letter: string; label: string }> = {
  modified: { letter: "M", label: "Modified" },
  added: { letter: "A", label: "Added" },
  deleted: { letter: "D", label: "Deleted" },
  renamed: { letter: "R", label: "Renamed" },
  untracked: { letter: "U", label: "Untracked" },
  conflict: { letter: "!", label: "Conflict" },
};

/** The last segment of a path, which is what a narrow column can show. */
function baseName(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/**
 * The folder a file sits in, relative to the project.
 *
 * The panel is about one folder, so a full path on every row would repeat what
 * the header already says. A file outside the project keeps its own folder,
 * which is how a sibling worktree's change is recognizable.
 */
function folderOf(path: string, cwd: string): string {
  const base = cwd.endsWith("/") ? cwd : `${cwd}/`;
  const relative = path.startsWith(base) ? path.slice(base.length) : path;
  const index = relative.lastIndexOf("/");
  return index <= 0 ? "" : relative.slice(0, index);
}

/** The worktree list, shown only where the project is a repository's top level. */
function Worktrees({
  worktrees,
  cwd,
}: {
  worktrees: WorktreeList;
  cwd: string;
}) {
  if (!worktrees.isGit || !worktrees.isTopLevel || worktrees.worktrees.length <= 1) {
    return null;
  }
  return (
    <div className="git-worktrees">
      <h3>Worktrees</h3>
      <ul className="worktree-list">
        {worktrees.worktrees.map((worktree) => {
          const current =
            worktrees.currentWorktreePath !== null &&
            worktree.path === worktrees.currentWorktreePath;
          return (
            <li
              key={worktree.path}
              className={current ? "worktree-row current" : "worktree-row"}
              title={worktree.path}
            >
              <span className="worktree-branch">{worktree.branch ?? "detached"}</span>
              {worktree.isMain ? <span className="worktree-badge">main</span> : null}
              <span className="worktree-path">
                {worktree.path === cwd ? baseName(worktree.path) : worktree.path}
              </span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function GitPanel({
  git,
  height,
  ref,
}: {
  git: GitState;
  /** The height the user dragged this pane to, or `null` for the CSS default. */
  height?: number | null;
  /** The element, for the divider above it to measure where the pane ends. */
  ref?: React.Ref<HTMLElement>;
}) {
  const status = git.status;

  return (
    <section
      className="git-panel"
      aria-label="Git"
      ref={ref}
      // A dragged height wins over the CSS cap: the divider already clamped it
      // against the panes that share the column.
      style={height ? { height: `${height}px`, maxHeight: "none" } : undefined}
    >
      <div className="git-panel-head">
        <h2>Git</h2>
        {status?.isGitRepository ? (
          <span className="git-branch" title={status.repositoryRoot ?? undefined}>
            {status.branch ?? "detached"}
          </span>
        ) : null}
        <button
          type="button"
          className="git-refresh"
          aria-label="Refresh Git status"
          title="Refresh"
          disabled={git.loading}
          onClick={() => void git.refresh()}
        >
          ↻
        </button>
      </div>

      {git.error ? (
        <p className="file-note file-error" role="alert">
          {git.error}
        </p>
      ) : null}

      {!git.error && status && !status.isGitRepository ? (
        <p className="file-note">
          {git.cwd || "This folder"} is not a Git repository.
        </p>
      ) : null}

      {!git.error && status?.isGitRepository ? (
        <div className="git-panel-body">
          {status.files.length === 0 ? (
            <p className="file-note">No changes in this working tree.</p>
          ) : (
            <>
              <div className="git-totals" aria-label="Line totals">
                <span className="git-added">+{status.additions}</span>
                <span className="git-deleted">-{status.deletions}</span>
                <span className="git-count">
                  {status.files.length} {status.files.length === 1 ? "file" : "files"}
                </span>
              </div>
              <ul className="git-files">
                {status.files.map((file) => {
                  const badge = STATUS[file.status] ?? STATUS.modified;
                  const active = git.selected === file.filePath;
                  return (
                    <li key={file.filePath}>
                      <button
                        type="button"
                        className={active ? "git-file active" : "git-file"}
                        title={file.filePath}
                        aria-pressed={active}
                        onClick={() =>
                          void git.select(active ? null : file.filePath)
                        }
                      >
                        <span className={`git-status git-${file.status}`} title={badge.label}>
                          {badge.letter}
                        </span>
                        <span className="git-file-name">{baseName(file.filePath)}</span>
                        <span className="git-file-folder">
                          {folderOf(file.filePath, git.cwd)}
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            </>
          )}
          {git.worktrees ? <Worktrees worktrees={git.worktrees} cwd={git.cwd} /> : null}
        </div>
      ) : null}
    </section>
  );
}

/** The patch of the file the Git panel has open. */
export function DiffPanel({ git }: { git: GitState }) {
  if (git.diffError) {
    return (
      <p className="file-note file-error" role="alert">
        {git.diffError}
      </p>
    );
  }
  if (git.diffLoading) {
    return <p className="file-note">Loading…</p>;
  }
  if (!git.diff || !git.diff.supported || !git.diff.patch) {
    return <p className="file-note">There is no diff to show for this file.</p>;
  }
  return (
    <div className="file-preview">
      <pre className="diff-body" data-testid="git-diff">
        {git.diff.patch}
      </pre>
    </div>
  );
}

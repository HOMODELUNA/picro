/**
 * The project bar: the folder, its trust state, and the decision.
 *
 * It sits above the settings bar because the folder decides what a *new* session
 * loads, which is more fundamental than the model it runs. A trusted project says
 * so; an untrusted one offers the decision, and never takes it on its own.
 */

import { useState, type KeyboardEvent } from "react";

import type { Project } from "@/hooks/useProject";

/** The last path component, for a compact label. */
export function folderLabel(cwd: string): string {
  const parts = cwd.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? cwd;
}

export function ProjectBar({ project }: { project: Project }) {
  const [editing, setEditing] = useState(false);
  const trust = project.trust;

  const submit = async (event?: KeyboardEvent<HTMLInputElement>) => {
    if (event && event.key !== "Enter") {
      return;
    }
    await project.apply();
    setEditing(false);
  };

  return (
    <div className="project-bar">
      <div className="project-head">
        <span className="project-label">Project</span>
        {editing ? (
          <input
            className="project-input"
            value={project.draft}
            autoFocus
            aria-label="Project folder"
            onChange={(event) => project.setDraft(event.target.value)}
            onKeyDown={(event) => void submit(event)}
            onBlur={() => setEditing(false)}
          />
        ) : (
          <button
            type="button"
            className="project-path"
            title={project.cwd}
            onClick={() => {
              setEditing(true);
              project.setDraft(project.cwd);
            }}
          >
            {folderLabel(project.cwd)}
            <span className="project-full">{project.cwd}</span>
          </button>
        )}

        {trust?.requiresTrust ? (
          trust.trusted ? (
            <span className="trust trust-on" title="This project's resources are loaded">
              trusted
            </span>
          ) : (
            <span className="trust trust-off" title="This project's resources are not loaded">
              untrusted
            </span>
          )
        ) : (
          <span className="trust trust-none" title="This folder has nothing that needs trust">
            no resources
          </span>
        )}
      </div>

      {/* The decision is offered only where it would change something. */}
      {trust?.requiresTrust && !trust.trusted ? (
        <div className="trust-prompt" role="group" aria-label="Project trust">
          <p>
            This project has settings or resources picro will not load until you allow
            it. Nothing is read from it yet.
          </p>
          <div className="trust-actions">
            <button
              type="button"
              className="trust-allow"
              disabled={project.busy}
              onClick={() => void project.decide(true)}
            >
              Trust this project
            </button>
            <span className="trust-note">A new session uses the decision.</span>
          </div>
        </div>
      ) : null}

      {trust?.requiresTrust && trust.trusted ? (
        <div className="trust-prompt">
          <button
            type="button"
            className="trust-revoke"
            disabled={project.busy}
            onClick={() => void project.decide(false)}
          >
            Revoke trust
          </button>
        </div>
      ) : null}

      {trust?.inherited ? (
        <p className="trust-note">
          The decision comes from {trust.decisionPath ?? "a parent folder"}.
        </p>
      ) : null}

      {project.error ? (
        <div className="settings-error" role="alert">
          <span>{project.error}</span>
          <button type="button" onClick={project.clearError}>
            Dismiss
          </button>
        </div>
      ) : null}
    </div>
  );
}

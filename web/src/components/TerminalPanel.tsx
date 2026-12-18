/**
 * A real shell in the open project, drawn by xterm.js, as a tab of the right
 * panel.
 *
 * The panel owns one shell from mount to unmount. Mounting creates it in the
 * project's folder, unmounting closes it, and changing the project replaces it:
 * that is what keeps a shell from outliving the pane that asked for it and from
 * pointing at the previous project after a switch. The right panel hides this
 * pane instead of unmounting it when another tab is in front, so looking at a
 * file does not kill the shell.
 *
 * Output arrives on the terminal's own SSE stream, separate from the chat's, so
 * a script printing megabytes cannot stall a reply.
 */

import { useEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";

import {
  closeTerminal,
  createTerminal,
  resizeTerminal,
  streamTerminal,
  writeTerminal,
} from "@/api/client";
import { folderLabel } from "@/components/ProjectBar";
import { describe } from "@/hooks/useAgentSession";

type Status = "connecting" | "running" | "exited" | "closed" | "error";

const STATUS_LABELS: Record<Status, string> = {
  connecting: "Connecting…",
  running: "Running",
  exited: "Exited",
  closed: "Closed",
  error: "Error",
};

export function TerminalPanel({
  cwd,
  onClose,
}: {
  /** The project the shell runs in. */
  cwd: string;
  onClose: () => void;
}) {
  const container = useRef<HTMLDivElement | null>(null);
  const [status, setStatus] = useState<Status>("connecting");
  const [error, setError] = useState<string | null>(null);
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [boundCwd, setBoundCwd] = useState("");

  useEffect(() => {
    const node = container.current;
    if (!node) {
      return;
    }

    let active = true;
    let id: string | null = null;
    let closeStream: (() => void) | null = null;
    let queuedInput = "";
    // Writes are serialized: two requests in flight could reach the pty out of
    // order and scramble a pasted line.
    let writes: Promise<void> = Promise.resolve();

    setStatus("connecting");
    setError(null);
    setExitCode(null);
    setBoundCwd("");

    const style = getComputedStyle(node);
    const terminal = new Terminal({
      cursorBlink: true,
      fontFamily:
        style.getPropertyValue("--mono").trim() ||
        'ui-monospace, "SF Mono", Menlo, Consolas, monospace',
      fontSize: 13,
      theme: {
        background: style.getPropertyValue("--surface").trim() || "#17171d",
        foreground: style.getPropertyValue("--foreground").trim() || "#f3f2ef",
        cursor: style.getPropertyValue("--accent").trim() || "#7dd3fc",
      },
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(node);
    try {
      fit.fit();
    } catch {
      // No layout yet (jsdom or a hidden pane); xterm keeps its default size and
      // the observer below fits again once the pane has one.
    }

    const send = (data: string) => {
      const current = id;
      if (!current) {
        queuedInput += data;
        return;
      }
      writes = writes
        .then(() => (active ? writeTerminal(current, data) : undefined))
        .catch((cause: unknown) => {
          if (active) {
            setError(describe(cause));
          }
        });
    };

    const dataDisposable = terminal.onData(send);
    const resizeDisposable = terminal.onResize(({ cols, rows }) => {
      if (id && active) {
        void resizeTerminal(id, cols, rows).catch((cause: unknown) => {
          if (active) {
            setError(describe(cause));
          }
        });
      }
    });

    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(() => {
        try {
          fit.fit();
        } catch {
          // A disposed terminal can race the observer's last callback.
        }
      });
      observer.observe(node);
    }

    createTerminal(cwd, terminal.cols || 80, terminal.rows || 24)
      .then((session) => {
        if (!active) {
          // The pane closed before the shell finished starting; close it here
          // rather than leak a shell nobody can see.
          void closeTerminal(session.id).catch(() => undefined);
          return;
        }
        id = session.id;
        setBoundCwd(session.cwd);
        setStatus("running");
        closeStream = streamTerminal(
          session.id,
          (event) => {
            if (!active) {
              return;
            }
            if (event.type === "output") {
              terminal.write(event.data);
            } else if (event.type === "exit") {
              setExitCode(event.exitCode);
              setStatus("exited");
              closeStream?.();
            } else {
              setStatus("closed");
              closeStream?.();
            }
          },
          () => {
            // EventSource reconnects on its own; the stream's `id:` frames make
            // the server replay what was missed.
          },
        );
        if (queuedInput) {
          const pending = queuedInput;
          queuedInput = "";
          send(pending);
        }
      })
      .catch((cause: unknown) => {
        if (active) {
          setStatus("error");
          setError(describe(cause));
        }
      });

    return () => {
      active = false;
      observer?.disconnect();
      closeStream?.();
      dataDisposable.dispose();
      resizeDisposable.dispose();
      terminal.dispose();
      if (id) {
        void closeTerminal(id).catch(() => undefined);
      }
    };
  }, [cwd]);

  const label =
    status === "exited" && exitCode !== null
      ? `${STATUS_LABELS[status]} (${exitCode})`
      : STATUS_LABELS[status];

  return (
    <section className="terminal-panel" aria-label="Terminal">
      <header className="terminal-head">
        <h2>Terminal</h2>
        <span className="terminal-cwd" title={boundCwd || cwd}>
          {folderLabel(boundCwd || cwd)}
        </span>
        <span
          className={`terminal-status terminal-${status}`}
          role={status === "error" ? "alert" : "status"}
        >
          {label}
        </span>
        <button
          type="button"
          className="terminal-close"
          aria-label="Close terminal"
          onClick={onClose}
        >
          Close
        </button>
      </header>
      {error ? (
        <p className="terminal-error" role="alert">
          {error}
        </p>
      ) : null}
      <div className="terminal-surface" ref={container} />
    </section>
  );
}

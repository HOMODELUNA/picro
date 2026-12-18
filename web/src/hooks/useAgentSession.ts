/**
 * One session's live state: its transcript, its run, and its failures.
 *
 * The hook owns three things the page should not: the event subscription, the
 * reducer state, and the mapping of a failed command to a message. `App` only
 * reads what it needs and calls `prompt`/`abort`.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  ApiFailure,
  compactSession,
  nameSession,
  openSession,
  readCommands,
  readContext,
  readSession,
  readState,
  renewLease,
  runShell,
  sendCommand,
  streamEvents,
  type NewSession,
} from "@/api/client";
import type { AgentState, AgentWireEvent, ServerCommand } from "@/api/types";
import { BUILTIN_COMMANDS, classifyInput } from "@/lib/composer";
import { emptyTranscript, normaliseMessages, reduce, type Transcript } from "@/lib/transcript";

/** A problem the page shows above the transcript. */
export type Notice = { kind: "error" | "info"; message: string };

/** How often the page renews its lease while open. */
const LEASE_MS = 60_000;
/** How often a running session's state is re-read to repair missed events. */
const RECONCILE_MS = 4_000;

export type SessionController = {
  sessionId: string | null;
  transcript: Transcript;
  /** A turn is running. */
  running: boolean;
  /** The provider stream is open but nothing is shown yet. */
  waiting: boolean;
  /** The event stream is not connected. */
  disconnected: boolean;
  state: AgentState | null;
  notice: Notice | null;
  /** `true` while the page is opening a session or starting the first prompt. */
  busy: boolean;
  /** Older history is being fetched. */
  loadingOlder: boolean;
  /** Whether a session file has messages before the ones shown. */
  hasOlder: boolean;
  /** The transcript is being read from the session file. */
  loadingHistory: boolean;
  dismissNotice: () => void;
  /**
   * Send whatever was typed in the composer: a prompt, a slash command, or a
   * shell command. The page's one entry point, so the classification lives here
   * rather than in the view.
   */
  send: (text: string) => Promise<void>;
  /** The slash commands the server discovered: prompt templates and skills. */
  commands: ServerCommand[];
  abort: () => Promise<void>;
  /** Prepend the next older window of messages. */
  loadOlder: () => Promise<void>;
};

/** The working directory a new session is opened in. */
export type SessionOptions = {
  cwd: string;
  /** Reuse an existing session instead of creating one. */
  sessionId?: string | null;
};

/**
 * Drive one session.
 *
 * A session id is stable for the life of the hook: changing `options.sessionId`
 * re-subscribes to a different session instead of rewriting the current one.
 */
export function useAgentSession(options: SessionOptions): SessionController {
  const { cwd, sessionId: requested } = options;
  const [sessionId, setSessionId] = useState<string | null>(requested ?? null);
  const [transcript, setTranscript] = useState<Transcript>(emptyTranscript);
  const [running, setRunning] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [disconnected, setDisconnected] = useState(false);
  const [state, setState] = useState<AgentState | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [busy, setBusy] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [loadingHistory, setLoadingHistory] = useState(false);
  // The oldest entry currently shown, which is the cursor for paging backwards.
  const oldestEntryId = useRef<string | null>(null);
  const hasOlder = useRef(false);
  const [olderState, setOlderState] = useState({ hasOlder: false });
  const [commands, setCommands] = useState<ServerCommand[]>([]);

  const sessionIdRef = useRef<string | null>(sessionId);
  sessionIdRef.current = sessionId;

  // The caller can point the hook at a different session, or at none at all
  // ("New"), without remounting it. A session the hook opened itself is already
  // equal to `requested`, so this only fires on a real switch.
  useEffect(() => {
    if ((requested ?? null) === sessionIdRef.current) {
      return;
    }
    sessionIdRef.current = requested ?? null;
    setSessionId(requested ?? null);
    setTranscript(emptyTranscript());
    setState(null);
    setNotice(null);
    setRunning(false);
    setWaiting(false);
  }, [requested]);

  const dismissNotice = useCallback(() => setNotice(null), []);

  /**
   * Replace the transcript with the session file's newest window.
   *
   * Only the settled tail is re-read: the user may have paged older messages in,
   * and refetching from the start would throw that away. The window taken is the
   * one the stream just finished, so a run always ends with the stored text.
   */
  const reloadTranscript = useCallback(async (id: string) => {
    if (sessionIdRef.current !== id) {
      return;
    }
    try {
      const detail = await readSession(id);
      if (sessionIdRef.current !== id) {
        return;
      }
      setTranscript((previous) => ({
        ...previous,
        streaming: null,
        // Keep whatever the user paged in: only the tail is authoritative from
        // the server, and a shorter file window must not erase older history.
        messages:
          detail.context.messages.length >= previous.messages.length
            ? normaliseMessages(detail.context.messages)
            : previous.messages,
      }));
      if (detail.context.hasMore) {
        hasOlder.current = true;
        setOlderState({ hasOlder: true });
      }
    } catch {
      // The stream's own events already rendered the run; a failed re-read is
      // not worth replacing them with an error banner.
    }
  }, []);

  /** Open a session when the page has none yet. */
  const ensureSession = useCallback(async (): Promise<string> => {
    const current = sessionIdRef.current;
    if (current) {
      return current;
    }
    const opened: NewSession = await openSession(cwd);
    sessionIdRef.current = opened.sessionId;
    setSessionId(opened.sessionId);
    return opened.sessionId;
  }, [cwd]);

  // Subscribe to the session's events, and re-subscribe when the session changes.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    setTranscript(emptyTranscript());
    setRunning(false);
    setWaiting(false);

    const close = streamEvents(
      sessionId,
      (event: AgentWireEvent) => {
        if (event.type === "heartbeat") {
          return;
        }
        if (event.type === "connected") {
          setDisconnected(false);
          setRunning(event.isStreaming);
          setWaiting(false);
          return;
        }
        if (event.type === "startup_error") {
          setNotice({ kind: "error", message: event.errorMessage });
          setWaiting(false);
          return;
        }
        if (event.type === "session_ended") {
          setRunning(false);
          setWaiting(false);
          return;
        }
        if (event.type === "prompt_error") {
          setNotice({ kind: "error", message: event.errorMessage });
          setWaiting(false);
          return;
        }
        if (event.type === "agent_start") {
          setRunning(true);
          setWaiting(true);
        }
        if (event.type === "agent_end") {
          // The stream's messages are complete, but a slow or dropped stream can
          // leave the last one short. Re-reading the session file is what makes
          // the transcript agree with what the server stored.
          const id = sessionIdRef.current;
          if (id) {
            void reloadTranscript(id);
          }
        }
        if (event.type === "agent_settled") {
          setRunning(false);
          setWaiting(false);
          // The state carries the context gauge, which the turn has just
          // changed; without a fresh read the footer would show the number from
          // before the reply.
          const id = sessionIdRef.current;
          if (id) {
            readState(id)
              .then((answer) => {
                if (sessionIdRef.current === id && answer.state) {
                  setState(answer.state);
                }
              })
              .catch(() => {
                // The next turn refreshes it; a stale gauge is not an error.
              });
          }
        }
        if (event.type === "compaction_start") {
          // A compaction is a request to the provider too: the page says it is
          // waiting, since nothing is streaming into the transcript yet.
          setWaiting(true);
        }
        if (event.type === "compaction_end") {
          setWaiting(false);
          if (event.errorMessage) {
            setNotice({ kind: "error", message: event.errorMessage });
          } else {
            // Compaction rewrites the stored history in place: the transcript
            // has to come from the file again, or the page would keep showing
            // the messages the summary replaced.
            const id = sessionIdRef.current;
            if (id) {
              void reloadTranscript(id);
              // Compaction is what the gauge is for: after it the context is
              // much smaller, and the footer has to say so.
              readState(id)
                .then((answer) => {
                  if (sessionIdRef.current === id && answer.state) {
                    setState(answer.state);
                  }
                })
                .catch(() => {
                  // The next settle refreshes it.
                });
            }
          }
        }
        setTranscript((previous) => reduce(previous, event));
      },
      () => setDisconnected(true),
    );

    return close;
  }, [sessionId]);

  // Read the session's existing transcript, so an opened history is not blank.
  // A session with no file (a brand new one) answers with an empty window.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let active = true;
    setLoadingHistory(true);
    oldestEntryId.current = null;
    hasOlder.current = false;
    setOlderState({ hasOlder: false });

    readSession(sessionId)
      .then((detail) => {
        if (!active) {
          return;
        }
        oldestEntryId.current = detail.context.oldestEntryId;
        hasOlder.current = detail.context.hasMore;
        setOlderState({ hasOlder: detail.context.hasMore });
        setTranscript({
          // A session file may hold a role this page does not render, or a user
          // message whose content is blocks: the normaliser drops the first and
          // flattens the second, so the renderer only sees shapes it knows.
          messages: normaliseMessages(detail.context.messages),
          streaming: null,
          tools: {},
          toolOrder: [],
        });
      })
      .catch((cause) => {
        if (active) {
          // A session file that cannot be read is worth saying out loud; an
          // unknown session simply starts empty.
          if (cause instanceof ApiFailure && cause.status !== 404) {
            setNotice({ kind: "error", message: cause.message });
          }
        }
      })
      .finally(() => {
        if (active) {
          setLoadingHistory(false);
        }
      });

    return () => {
      active = false;
    };
  }, [sessionId]);

  /** Prepend the next older window, keeping the scroll position meaningful. */
  const loadOlder = useCallback(async () => {
    const id = sessionIdRef.current;
    const before = oldestEntryId.current;
    if (!id || !before || !hasOlder.current || loadingOlder) {
      return;
    }
    setLoadingOlder(true);
    try {
      const window = await readContext(id, before);
      oldestEntryId.current = window.oldestEntryId;
      hasOlder.current = window.hasMore;
      setOlderState({ hasOlder: window.hasMore });
      setTranscript((previous) => ({
        ...previous,
        messages: [...normaliseMessages(window.messages), ...previous.messages],
      }));
    } catch (cause) {
      setNotice({ kind: "error", message: describe(cause) });
    } finally {
      setLoadingOlder(false);
    }
  }, [loadingOlder]);

  // Renew the lease while the session is open, so the server does not reap it
  // out from under a page the user is still looking at. A hidden tab keeps
  // renewing: its session stays open, and the stream is what it lets go of.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let cancelled = false;
    const renew = () => {
      if (cancelled) {
        return;
      }
      renewLease(sessionId)
        .then((answer) => {
          if (!cancelled && answer.running) {
            setRunning(true);
          }
        })
        .catch(() => {
          // A failed renewal is not worth a banner: the next one may work, and
          // the watch below reports a server that is really gone.
        });
    };
    renew();
    const timer = window.setInterval(renew, LEASE_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [sessionId]);

  // Reconcile a running session against the server, so an event the stream
  // dropped cannot leave the page stuck on "running" or on a stale reply.
  useEffect(() => {
    if (!sessionId || !running) {
      return;
    }
    let cancelled = false;
    const timer = window.setInterval(() => {
      if (cancelled) {
        return;
      }
      readState(sessionId)
        .then((answer) => {
          if (cancelled) {
            return;
          }
          if (!answer.running) {
            // The run finished while this page was not listening: the stream is
            // about to settle it, or already did.
            setWaiting(false);
            setRunning(false);
            return;
          }
          if (answer.state) {
            setState(answer.state);
          }
        })
        .catch(() => {
          // Same reasoning as the lease: a transient failure is not an error.
        });
    }, RECONCILE_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [sessionId, running]);

  // Learn the session's model and thinking level, which the header shows.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let active = true;
    readState(sessionId)
      .then((answer) => {
        if (active && answer.state) {
          setState(answer.state);
        }
      })
      .catch(() => {
        // The header simply stays empty; the event stream carries the same
        // information once a turn starts.
      });
    return () => {
      active = false;
    };
  }, [sessionId]);

  // The commands the server discovered — prompt templates and skills — are a
  // property of the session's folder and settings, so they are read once when
  // the session changes. The server answers this while a turn is running too, so
  // there is nothing to re-ask for when a turn starts or settles: a second
  // request per turn was only noise (and, before the server learned to answer
  // it, a 400 the browser logged as a console error).
  useEffect(() => {
    if (!sessionId) {
      setCommands([]);
      return;
    }
    let active = true;
    readCommands(sessionId)
      .then((list) => {
        if (active) {
          setCommands(list);
        }
      })
      .catch(() => {
        // No server commands is a usable state: the built-ins still work.
      });
    return () => {
      active = false;
    };
  }, [sessionId]);

  const prompt = useCallback(
    async (message: string) => {
      const text = message.trim();
      if (!text) {
        return;
      }
      setBusy(true);
      setNotice(null);
      try {
        const id = await ensureSession();
        // The user's message appears at once: waiting for the server to echo it
        // would leave the composer looking unresponsive.
        setTranscript((previous) => ({
          ...previous,
          messages: [
            ...previous.messages,
            { role: "user", content: text, timestamp: Date.now() },
          ],
        }));
        setWaiting(true);
        await sendCommand(id, { type: "prompt", message: text });
      } catch (error) {
        setWaiting(false);
        setNotice({ kind: "error", message: describe(error) });
      } finally {
        setBusy(false);
      }
    },
    [ensureSession],
  );

  /**
   * Send whatever was typed in the composer.
   *
   * The classification is the TUI's: a `/name` is a command, a `!command` runs a
   * shell, and anything else is a prompt. A command that fails is reported in
   * the banner, not added to the transcript, so a typo never looks like a
   * message the model read.
   */
  const send = useCallback(
    async (text: string) => {
      const templates = commands
        .filter((command) => command.source === "prompt")
        .map((command) => command.name);
      const input = classifyInput(text, templates);
      switch (input.kind) {
        case "prompt":
          await prompt(input.text);
          return;
        case "shell": {
          if (!input.command) {
            setNotice({ kind: "error", message: `!${input.intoContext ? "" : "!"} needs a command` });
            return;
          }
          setBusy(true);
          setNotice(null);
          try {
            const id = await ensureSession();
            // A shell command is shown as it is emitted: the events carry the
            // output, so nothing is added to the transcript optimistically.
            setWaiting(true);
            await runShell(id, input.command, !input.intoContext);
          } catch (error) {
            setWaiting(false);
            setNotice({ kind: "error", message: describe(error) });
          } finally {
            setBusy(false);
          }
          return;
        }
        case "compact": {
          const id = sessionIdRef.current;
          if (!id) {
            setNotice({ kind: "error", message: "Send a message first; there is nothing to compact." });
            return;
          }
          setBusy(true);
          setNotice(null);
          try {
            await compactSession(id, input.instructions);
          } catch (error) {
            setNotice({ kind: "error", message: describe(error) });
          } finally {
            setBusy(false);
          }
          return;
        }
        case "name": {
          const id = sessionIdRef.current;
          if (!id) {
            setNotice({ kind: "error", message: "Send a message first; the session gets its name when it exists." });
            return;
          }
          if (!input.name) {
            setNotice({ kind: "error", message: "Usage: /name <name>" });
            return;
          }
          setBusy(true);
          setNotice(null);
          try {
            await nameSession(id, input.name);
            // The header reads the name from the server; re-reading the state
            // shows the new one without waiting for the next poll.
            const answer = await readState(id);
            if (answer.state) {
              setState(answer.state);
            }
          } catch (error) {
            setNotice({ kind: "error", message: describe(error) });
          } finally {
            setBusy(false);
          }
          return;
        }
        case "session": {
          setNotice({
            kind: "info",
            message: sessionIdRef.current
              ? `Session ${sessionIdRef.current} in ${cwd}`
              : `No session yet; new messages start one in ${cwd}`,
          });
          return;
        }
        case "skill": {
          // A skill is a prompt: the server expands `/skill:<name>` from the
          // message itself, so the message is sent as typed and the transcript
          // shows what the user wrote.
          await prompt(`/skill:${input.name}${input.args ? ` ${input.args}` : ""}`);
          return;
        }
        case "unsupported":
          setNotice({
            kind: "error",
            message: `/${input.name} is not available in the Web UI; use the picro terminal for it.`,
          });
          return;
        case "unknown":
          setNotice({
            kind: "error",
            message: `Unknown command /${input.name}. ${slashHint(commands)}`,
          });
          return;
      }
    },
    [commands, cwd, ensureSession, prompt],
  );

  const abort = useCallback(async () => {
    const id = sessionIdRef.current;
    if (!id) {
      return;
    }
    try {
      await sendCommand(id, { type: "abort" });
    } catch (error) {
      setNotice({ kind: "error", message: describe(error) });
    }
  }, []);

  return useMemo(
    () => ({
      sessionId,
      transcript,
      running,
      waiting,
      disconnected,
      state,
      notice,
      busy,
      loadingOlder,
      hasOlder: olderState.hasOlder,
      loadingHistory,
      dismissNotice,
      send,
      commands,
      abort,
      loadOlder,
    }),
    [
      sessionId,
      transcript,
      running,
      waiting,
      disconnected,
      state,
      notice,
      busy,
      loadingOlder,
      olderState,
      loadingHistory,
      dismissNotice,
      send,
      commands,
      abort,
      loadOlder,
    ],
  );
}

/** The hint an unknown slash command ends with. */
function slashHint(commands: readonly ServerCommand[]): string {
  const names = [
    ...BUILTIN_COMMANDS.map((command) => `/${command.name}`),
    ...commands.map((command) => `/${command.name}`),
  ];
  return `Try ${names.join(", ")}.`;
}

/** The message to show for a failed call. */
export function describe(error: unknown): string {
  if (error instanceof ApiFailure) {
    return error.message;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

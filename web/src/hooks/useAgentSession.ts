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
  openSession,
  readContext,
  readSession,
  readState,
  sendCommand,
  streamEvents,
  type NewSession,
} from "@/api/client";
import type { AgentState, AgentWireEvent } from "@/api/types";
import { emptyTranscript, reduce, type Transcript } from "@/lib/transcript";

/** A problem the page shows above the transcript. */
export type Notice = { kind: "error" | "info"; message: string };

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
  prompt: (message: string) => Promise<void>;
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
        if (event.type === "agent_settled") {
          setRunning(false);
          setWaiting(false);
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
          messages: detail.context.messages,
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
        messages: [...window.messages, ...previous.messages],
      }));
    } catch (cause) {
      setNotice({ kind: "error", message: describe(cause) });
    } finally {
      setLoadingOlder(false);
    }
  }, [loadingOlder]);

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
      prompt,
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
      prompt,
      abort,
      loadOlder,
    ],
  );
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

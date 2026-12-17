/**
 * The chat column: transcript, tool cards, and the composer.
 *
 * The composer stays enabled while a turn runs, because the control layer queues
 * a follow-up instead of rejecting it; the stop button appears beside it for the
 * same reason.
 */

import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";

import { MessageView } from "@/components/MessageView";
import { ProjectBar } from "@/components/ProjectBar";
import { SettingsPanel, type PreferenceState } from "@/components/SettingsPanel";
import { SettingsBar } from "@/components/SettingsBar";
import { ToolCallCard } from "@/components/ToolCallCard";
import type { SessionController } from "@/hooks/useAgentSession";
import { calledToolIds, toolCards } from "@/lib/transcript";
import type { AppearanceStore } from "@/hooks/useAppearance";
import type { Project } from "@/hooks/useProject";
import type { Settings } from "@/hooks/useSessionSettings";

/**
 * Keep the newest message in view unless the user scrolled up to read.
 *
 * Returns the element to place after the transcript; scrolling the user's own
 * position away mid-turn would be worse than missing the newest line.
 */
function useStickToBottom(dependency: unknown) {
  const end = useRef<HTMLDivElement | null>(null);
  const stick = useRef(true);

  useEffect(() => {
    const node = end.current;
    if (!node) {
      return;
    }
    const scroller = node.closest(".chat-scroll");
    if (!scroller) {
      return;
    }
    const onScroll = () => {
      const remaining = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
      stick.current = remaining < 80;
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    return () => scroller.removeEventListener("scroll", onScroll);
  }, []);

  useEffect(() => {
    if (stick.current) {
      end.current?.scrollIntoView({ block: "end" });
    }
  }, [dependency]);

  return end;
}

export function ChatWindow({
  session,
  settings,
  project,
  preferences,
  appearance,
}: {
  session: SessionController;
  settings: Settings;
  project: Project;
  preferences: PreferenceState;
  appearance: AppearanceStore;
}) {
  const [draft, setDraft] = useState("");
  const { transcript } = session;
  const end = useStickToBottom(transcript);
  // A tool call renders inside the reply that made it, so a card only appears
  // here when no message names it — a call whose reply has not arrived yet.
  const cards = toolCards(transcript);
  const named = new Set(calledToolIds(transcript.messages, transcript.streaming));
  const orphans = transcript.toolOrder.filter((id) => !named.has(id));

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    const text = draft;
    if (!text.trim() || session.busy) {
      return;
    }
    setDraft("");
    await session.prompt(text);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // Enter sends, Shift+Enter breaks the line: the convention every chat has.
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void submit();
    }
  };

  const empty =
    transcript.messages.length === 0 && !transcript.streaming && transcript.toolOrder.length === 0;

  return (
    <section className="chat">
      <header className="chat-head">
        <div>
          <h1>{session.state?.sessionName ?? "New session"}</h1>
          <p className="chat-meta">
            {session.sessionId ? session.sessionId.slice(0, 8) : "not started"}
          </p>
        </div>
        <div className="chat-head-actions">
          <span className={`chat-state chat-${session.running ? "running" : "idle"}`}>
            {session.running ? "running" : "idle"}
          </span>
          <SettingsPanel preferences={preferences} appearance={appearance} />
        </div>
      </header>

      <ProjectBar project={project} />
      <SettingsBar settings={settings} />

      {session.disconnected ? (
        <p className="banner banner-warn" role="status">
          The event stream disconnected. Reconnecting…
        </p>
      ) : null}

      {session.notice ? (
        <div className="banner banner-error" role="alert">
          <span>{session.notice.message}</span>
          <button type="button" onClick={session.dismissNotice}>
            Dismiss
          </button>
        </div>
      ) : null}

      <div className="chat-scroll">
        {session.hasOlder ? (
          <button
            type="button"
            className="load-older"
            onClick={() => void session.loadOlder()}
            disabled={session.loadingOlder}
          >
            {session.loadingOlder ? "Loading…" : "Load earlier messages"}
          </button>
        ) : null}

        {session.loadingHistory ? (
          <p className="chat-waiting" role="status">
            Loading the session…
          </p>
        ) : null}

        {empty && !session.loadingHistory ? (
          <div className="chat-empty">
            <h2>Ask picro about this project</h2>
            <p>
              picro reads and edits files in the working directory. Its replies stream here, and
              each tool it runs appears as a card you can open.
            </p>
          </div>
        ) : null}

        {transcript.messages.map((message, index) => (
          <MessageView key={`${message.role}-${index}`} message={message} cards={cards} />
        ))}

        {transcript.streaming ? (
          <MessageView message={transcript.streaming} streaming cards={cards} />
        ) : null}

        {session.waiting && !transcript.streaming ? (
          <p className="chat-waiting" role="status">
            Waiting for the model…
          </p>
        ) : null}

        {orphans.length > 0 ? (
          <div className="tool-cards">
            {orphans.map((id) => (
              <ToolCallCard key={id} card={cards[id] ?? transcript.tools[id]} />
            ))}
          </div>
        ) : null}

        <div ref={end} />
      </div>

      <form className="composer" onSubmit={submit}>
        <textarea
          value={draft}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={onKeyDown}
          placeholder="Send a message…"
          rows={3}
          aria-label="Message"
        />
        <div className="composer-actions">
          <span className="composer-hint">Enter sends · Shift+Enter adds a line</span>
          {session.running ? (
            <button type="button" className="stop" onClick={() => void session.abort()}>
              Stop
            </button>
          ) : null}
          <button type="submit" className="send" disabled={!draft.trim() || session.busy}>
            {session.busy ? "Sending…" : "Send"}
          </button>
        </div>
      </form>
    </section>
  );
}

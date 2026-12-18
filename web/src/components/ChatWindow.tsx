/**
 * The chat column: transcript, tool cards, and the composer.
 *
 * The composer stays enabled while a turn runs, because the control layer queues
 * a follow-up instead of rejecting it; the stop button appears beside it for the
 * same reason.
 *
 * The composer is also the command line. A `/` at the start of an empty-ish
 * draft opens the command menu — built-ins plus whatever templates and skills
 * the server discovered — and a `!` or `!!` runs a shell command in the project
 * folder. What the text means is classified by `lib/composer`, not here.
 */

import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";

import { MessageView } from "@/components/MessageView";
import { ProjectBar } from "@/components/ProjectBar";
import { SettingsPanel, type PreferenceState } from "@/components/SettingsPanel";
import { SettingsBar } from "@/components/SettingsBar";
import { ToolCallCard } from "@/components/ToolCallCard";
import type { SessionController } from "@/hooks/useAgentSession";
import type { DraftStore } from "@/hooks/useDraft";
import { slashMenu, type CompletionCandidate } from "@/lib/composer";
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
  draft: box,
}: {
  session: SessionController;
  settings: Settings;
  project: Project;
  preferences: PreferenceState;
  appearance: AppearanceStore;
  /**
   * The composer's draft, owned above this component so a panel can insert a
   * file mention into it. The textarea stays here: the box is shared, the
   * editing is not.
   */
  draft: DraftStore;
}) {
  const draft = box.draft;
  const setDraft = box.setDraft;
  const input = useRef<HTMLTextAreaElement | null>(null);
  // Which candidate the arrow keys have selected in the command menu.
  const [highlight, setHighlight] = useState(0);

  // A mention inserted from the file panel lands in this box; the caret belongs
  // at the end of it so the user can keep typing straight away.
  useEffect(() => {
    if (box.focusTicket === 0) {
      return;
    }
    const node = input.current;
    if (!node) {
      return;
    }
    node.focus();
    const end = node.value.length;
    node.setSelectionRange(end, end);
  }, [box.focusTicket]);
  const { transcript } = session;
  const end = useStickToBottom(transcript);
  // A tool call renders inside the reply that made it, so a card only appears
  // here when no message names it — a call whose reply has not arrived yet.
  const cards = toolCards(transcript);
  const named = new Set(calledToolIds(transcript.messages, transcript.streaming));
  const orphans = transcript.toolOrder.filter((id) => !named.has(id));

  const menu = slashMenu(draft, session.commands);
  const candidates: CompletionCandidate[] = menu ?? [];
  const selected = candidates.length > 0 ? Math.min(highlight, candidates.length - 1) : -1;

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    const text = draft;
    if (!text.trim() || session.busy) {
      return;
    }
    box.clear();
    setHighlight(0);
    await session.send(text);
  };

  /** Put a candidate into the draft, ready for its arguments. */
  const complete = (candidate: CompletionCandidate) => {
    setDraft(`${candidate.insert} `);
    setHighlight(0);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // The command menu answers the arrow keys and Tab while it is open, so a
    // command can be chosen without typing all of it. Enter still sends what is
    // in the box: a bare `/compact` is a complete command on its own.
    if (candidates.length > 0) {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        setHighlight((value) => (value + 1) % candidates.length);
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        setHighlight((value) => (value - 1 + candidates.length) % candidates.length);
        return;
      }
      if (event.key === "Tab") {
        event.preventDefault();
        complete(candidates[selected]);
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setDraft("");
        setHighlight(0);
        return;
      }
    }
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
        {candidates.length > 0 ? (
          <ul className="command-menu" role="listbox" aria-label="Commands">
            {candidates.map((candidate, index) => (
              <li key={`${candidate.source}:${candidate.name}`}>
                <button
                  type="button"
                  role="option"
                  aria-selected={index === selected}
                  className={index === selected ? "command-row active" : "command-row"}
                  // A click must not take focus from the composer, or the
                  // command it inserts could not be typed into.
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => complete(candidate)}
                >
                  <span className="command-name">{candidate.name}</span>
                  <span className="command-description">{candidate.description}</span>
                </button>
              </li>
            ))}
          </ul>
        ) : null}
        <textarea
          ref={input}
          value={draft}
          onChange={(event) => {
            setDraft(event.target.value);
            setHighlight(0);
          }}
          onKeyDown={onKeyDown}
          placeholder="Send a message, / for commands, ! for a shell command…"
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

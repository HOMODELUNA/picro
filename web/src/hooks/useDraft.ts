/**
 * The composer's draft, shared with the panels that insert into it.
 *
 * The file panel and the composer are in different columns, and a mention is
 * written in one and read in the other. Keeping the draft here — above both —
 * is what lets a file's `@` button put its path into the box, and what lets the
 * composer focus itself afterwards so the user can keep typing.
 *
 * `insert` appends, keeping what was already typed; `focus` is a request rather
 * than a direct DOM call, so the composer stays the only thing that knows its
 * own textarea.
 */
import { useCallback, useState } from "react";

export type DraftStore = {
  draft: string;
  setDraft: (value: string) => void;
  /** Append text to the draft, separating it from what was there by a space. */
  insert: (text: string) => void;
  /** Ask the composer to take the keyboard focus, and to choose a target. */
  focus: () => void;
  /** The value the composer watches to know a focus request is new. */
  focusTicket: number;
  /** Clear the box, for the paths that send or reset it. */
  clear: () => void;
};

export function useDraft(): DraftStore {
  const [draft, setDraft] = useState("");
  const [focusTicket, setFocusTicket] = useState(0);

  const insert = useCallback((text: string) => {
    setDraft((previous) => {
      const existing = previous.replace(/\s+$/, "");
      return existing ? `${existing} ${text}` : text;
    });
  }, []);

  const focus = useCallback(() => setFocusTicket((ticket) => ticket + 1), []);
  const clear = useCallback(() => setDraft(""), []);

  return { draft, setDraft, insert, focus, focusTicket, clear };
}

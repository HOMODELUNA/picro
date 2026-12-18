/**
 * The server-side session defaults, read and written through the settings API.
 *
 * These live in picro's own settings file, so a change made here also applies to
 * the terminal. Appearance is a separate concern with a separate store: it
 * belongs to the browser, not the project.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { describe } from "@/hooks/useAgentSession";
import { readSettings, writeSettings } from "@/api/client";

/** The session defaults the server stores. */
export type ServerSettings = {
  defaultProvider: string | null;
  defaultModel: string | null;
  defaultThinkingLevel: string | null;
  defaultTools: string[] | null;
  hideThinkingBlock: boolean;
};

export type PreferenceState = {
  settings: ServerSettings | null;
  /** The levels a default thinking level may be set to. */
  levels: string[];
  /** The tools a default preset may contain. */
  available: string[];
  error: string | null;
  /** A save is in flight. */
  saving: boolean;
  /** Whether the panel is open. */
  open: boolean;
  toggle: () => void;
  close: () => void;
  save: (changes: Partial<ServerSettings>) => Promise<void>;
  reload: () => void;
  clearError: () => void;
};

/**
 * Read and write the server-side defaults.
 *
 * `levels` and `available` come from the model and tool endpoints rather than
 * being hard-coded here: the choices a user may set a default to are exactly the
 * choices a session could be switched to.
 */
export function usePreferences(levels: string[], available: string[]): PreferenceState {
  const [settings, setSettings] = useState<ServerSettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [open, setOpen] = useState(false);
  const mounted = useRef(true);

  const reload = useCallback(() => {
    readSettings()
      .then((body) => {
        if (mounted.current) {
          setSettings(body.effective as ServerSettings);
        }
      })
      .catch((cause) => {
        if (mounted.current) {
          setError(describe(cause));
        }
      });
  }, []);

  useEffect(() => {
    mounted.current = true;
    reload();
    return () => {
      mounted.current = false;
    };
  }, [reload]);

  const save = useCallback(
    async (changes: Partial<ServerSettings>) => {
      setSaving(true);
      setError(null);
      try {
        const body = await writeSettings(changes as Record<string, unknown>);
        setSettings(body.effective as ServerSettings);
      } catch (cause) {
        // The panel stays on the old values: a refused write changed nothing, and
        // showing the new value would tell the user a lie about the next session.
        setError(describe(cause));
      } finally {
        setSaving(false);
      }
    },
    [],
  );

  const clearError = useCallback(() => setError(null), []);

  return {
    settings,
    levels,
    available,
    error,
    saving,
    open,
    toggle: () => setOpen((value) => !value),
    close: () => setOpen(false),
    save,
    reload,
    clearError,
  };
}

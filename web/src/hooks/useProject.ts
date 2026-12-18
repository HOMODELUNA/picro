/**
 * The project bar: which folder a new session starts in, and whether its
 * resources may be loaded.
 *
 * Trust is deliberately a two-step gesture. The page reads the status when the
 * folder changes, and only a click on "Trust this project" records a decision —
 * opening the page, or typing a path, never trusts anything on its own.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { readTrust, setTrust, validateCwd } from "@/api/client";
import type { TrustStatus } from "@/api/types";
import { describe } from "@/hooks/useAgentSession";

export type Project = {
  /** The folder a new session will use, as the server resolved it. */
  cwd: string;
  /** The folder as the user typed it. */
  draft: string;
  setDraft: (value: string) => void;
  /** Validate and adopt the typed folder. */
  apply: () => Promise<void>;
  trust: TrustStatus | null;
  /** Record a decision; the only way a project becomes trusted. */
  decide: (trusted: boolean) => Promise<void>;
  error: string | null;
  busy: boolean;
  clearError: () => void;
};

/**
 * Track the folder a session is created in.
 *
 * `initial` comes from the server's own working directory, so a page opened
 * without a choice starts where picro was started.
 */
export function useProject(initial: string): Project {
  const [cwd, setCwd] = useState(initial);
  const [draft, setDraft] = useState(initial);
  const [trust, setTrustStatus] = useState<TrustStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // Read the status whenever the folder changes. Reading never records a
  // decision, so this cannot trust a project by itself.
  useEffect(() => {
    if (!cwd) {
      return;
    }
    let active = true;
    readTrust(cwd)
      .then((status) => {
        if (active) {
          setTrustStatus(status);
        }
      })
      .catch((cause) => {
        if (active) {
          setTrustStatus(null);
          setError(describe(cause));
        }
      });
    return () => {
      active = false;
    };
  }, [cwd]);

  const apply = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const resolved = await validateCwd(draft);
      setCwd(resolved);
      setDraft(resolved);
    } catch (cause) {
      setError(describe(cause));
    } finally {
      setBusy(false);
    }
  }, [draft]);

  const decide = useCallback(
    async (trusted: boolean) => {
      setBusy(true);
      setError(null);
      try {
        const status = await setTrust(cwd, trusted);
        setTrustStatus(status);
      } catch (cause) {
        setError(describe(cause));
      } finally {
        setBusy(false);
      }
    },
    [cwd],
  );

  const clearError = useCallback(() => setError(null), []);

  return {
    cwd,
    draft,
    setDraft,
    apply,
    trust,
    decide,
    error,
    busy,
    clearError,
  };
}

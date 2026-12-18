/**
 * The session's model, thinking level, and tool selection.
 *
 * All three are chosen for the *next* turn, not the current one: picro's control
 * layer applies a switch to the request that follows it. The hook therefore reads
 * the server's current values rather than tracking a local guess, so a page that
 * reloads, or a second tab, shows what the session will actually send.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { describe } from "@/hooks/useAgentSession";
import { readModels, readToolSettings, sendCommand } from "@/api/client";
import type { ModelsData, ToolSettings } from "@/api/types";

/** The model's own identifier, which is what a session stores. */
export type ModelRef = { provider: string; modelId: string };

export type Settings = {
  models: ModelsData | null;
  tools: ToolSettings | null;
  /** The model the session is using. */
  current: ModelRef | null;
  thinkingLevel: string | null;
  /** Thinking levels the current model accepts. */
  levels: string[];
  error: string | null;
  /** A switch is in flight. */
  saving: boolean;
  selectModel: (model: ModelRef) => Promise<void>;
  selectThinking: (level: string) => Promise<void>;
  selectTools: (names: string[]) => Promise<void>;
  clearError: () => void;
};

/** `provider:id`, the key pi-web uses for model maps. */
export function modelKey(model: ModelRef): string {
  return `${model.provider}:${model.modelId}`;
}

/**
 * Read and change a session's model, thinking level, and tools.
 *
 * `sessionId` may be null before the first prompt; the answers then describe the
 * server defaults, and a switch is remembered for the session the prompt creates.
 */
export function useSessionSettings(sessionId: string | null): Settings {
  const [models, setModels] = useState<ModelsData | null>(null);
  const [tools, setTools] = useState<ToolSettings | null>(null);
  const [current, setCurrent] = useState<ModelRef | null>(null);
  const [thinkingLevel, setThinkingLevel] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const mounted = useRef(true);

  // The model list is a server-wide answer, so one read serves every session.
  useEffect(() => {
    mounted.current = true;
    readModels()
      .then((data) => {
        if (!mounted.current) {
          return;
        }
        setModels(data);
        setCurrent((previous) => previous ?? data.defaultModel);
        setThinkingLevel((previous) => previous ?? data.defaultThinkingLevel);
      })
      .catch((cause) => {
        if (mounted.current) {
          setError(describe(cause));
        }
      });
    readToolSettings()
      .then((data) => {
        if (mounted.current) {
          setTools(data);
        }
      })
      .catch(() => {
        // The tool panel stays empty; a model switch still works.
      });
    return () => {
      mounted.current = false;
    };
  }, []);

  // A session reports the values it actually holds, which win over the defaults:
  // a session may have been switched by another tab since this page loaded.
  useEffect(() => {
    if (!sessionId) {
      return;
    }
    let active = true;
    sendCommand<{ model?: { provider?: string; id?: string }; thinkingLevel?: string }>(
      sessionId,
      { type: "get_state" },
    )
      .then((state) => {
        if (!active || !state) {
          return;
        }
        if (state.model?.provider && state.model.id) {
          setCurrent({ provider: state.model.provider, modelId: state.model.id });
        }
        if (state.thinkingLevel) {
          setThinkingLevel(state.thinkingLevel);
        }
      })
      .catch(() => {
        // A session that is not open yet keeps the defaults.
      });
    return () => {
      active = false;
    };
  }, [sessionId]);

  const selectModel = useCallback(
    async (model: ModelRef) => {
      if (!sessionId) {
        // Nothing to switch yet: the next prompt creates the session with the
        // server's defaults, so tell the user why the choice did not stick.
        setError("Send a message first; the model is chosen when the session starts.");
        return;
      }
      setSaving(true);
      setError(null);
      try {
        await sendCommand(sessionId, {
          type: "set_model",
          provider: model.provider,
          modelId: model.modelId,
        });
        setCurrent(model);
      } catch (cause) {
        setError(describe(cause));
      } finally {
        setSaving(false);
      }
    },
    [sessionId],
  );

  const selectThinking = useCallback(
    async (level: string) => {
      if (!sessionId) {
        setError("Send a message first; the thinking level is chosen when the session starts.");
        return;
      }
      setSaving(true);
      setError(null);
      try {
        // The control layer resolves the level against the model and reports the
        // level it actually applied, which may be lower than the one asked for.
        const answer = await sendCommand<{ level?: string }>(sessionId, {
          type: "set_thinking_level",
          level,
        });
        setThinkingLevel(answer?.level ?? level);
      } catch (cause) {
        setError(describe(cause));
      } finally {
        setSaving(false);
      }
    },
    [sessionId],
  );

  const selectTools = useCallback(
    async (names: string[]) => {
      if (!sessionId) {
        setError("Send a message first; the tools are chosen when the session starts.");
        return;
      }
      setSaving(true);
      setError(null);
      try {
        await sendCommand(sessionId, { type: "set_tools", toolNames: names });
        setTools((previous) => (previous ? { ...previous, tools: names } : previous));
      } catch (cause) {
        setError(describe(cause));
      } finally {
        setSaving(false);
      }
    },
    [sessionId],
  );

  const clearError = useCallback(() => setError(null), []);

  const levels =
    models && current ? (models.thinkingLevels[modelKey(current)] ?? []) : [];

  return {
    models,
    tools,
    current,
    thinkingLevel,
    levels,
    error,
    saving,
    selectModel,
    selectThinking,
    selectTools,
    clearError,
  };
}

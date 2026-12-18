/**
 * The settings bar: model, thinking level, and tools.
 *
 * All three are dropdowns rather than a settings page, because each one is a
 * decision made in the middle of a conversation ("this needs a stronger model").
 * A change applies to the next turn; the bar says so, since a switch during a
 * running turn would otherwise look like it took effect immediately.
 */

import { useState } from "react";

import type { ModelEntry } from "@/api/types";
import type { Settings } from "@/hooks/useSessionSettings";
import { modelKey } from "@/hooks/useSessionSettings";

/** Models grouped by provider, in the order the server listed them. */
function groupByProvider(
  models: ModelEntry[],
): Record<string, ModelEntry[]> {
  const groups: Record<string, ModelEntry[]> = {};
  for (const model of models) {
    (groups[model.providerName] ??= []).push(model);
  }
  return groups;
}

/** A short label for a thinking level. */
function thinkingLabel(level: string): string {
  return level === "off" ? "no thinking" : level;
}

export function SettingsBar({ settings }: { settings: Settings }) {
  const [toolsOpen, setToolsOpen] = useState(false);
  const models = settings.models;
  const selectedTools = settings.tools?.tools ?? [];
  const available = settings.tools?.available ?? [];

  const toggleTool = (name: string) => {
    const next = selectedTools.includes(name)
      ? selectedTools.filter((tool) => tool !== name)
      : [...selectedTools, name];
    void settings.selectTools(next);
  };

  return (
    <div className="settings-bar">
      <label className="setting">
        <span>Model</span>
        <select
          value={settings.current ? modelKey(settings.current) : ""}
          disabled={!models || settings.saving}
          onChange={(event) => {
            const key = event.target.value;
            const model = models?.modelList.find(
              (entry) => modelKey({ provider: entry.provider, modelId: entry.id }) === key,
            );
            if (model) {
              void settings.selectModel({ provider: model.provider, modelId: model.id });
            }
          }}
        >
          {!settings.current ? <option value="">default</option> : null}
          {/* Grouping by provider keeps a long list readable. */}
          {Object.entries(groupByProvider(models?.modelList ?? [])).map(([provider, entries]) => (
            <optgroup key={provider} label={provider}>
              {entries.map((entry) => (
                <option
                  key={modelKey({ provider: entry.provider, modelId: entry.id })}
                  value={modelKey({ provider: entry.provider, modelId: entry.id })}
                >
                  {entry.name}
                </option>
              ))}
            </optgroup>
          ))}
        </select>
      </label>

      <label className="setting">
        <span>Thinking</span>
        <select
          value={settings.thinkingLevel ?? ""}
          disabled={settings.levels.length === 0 || settings.saving}
          onChange={(event) => void settings.selectThinking(event.target.value)}
        >
          {settings.levels.length === 0 ? <option value="">n/a</option> : null}
          {settings.levels.map((level) => (
            <option key={level} value={level}>
              {thinkingLabel(level)}
            </option>
          ))}
        </select>
      </label>

      <div className="setting setting-tools">
        <button
          type="button"
          className="tools-toggle"
          aria-expanded={toolsOpen}
          onClick={() => setToolsOpen((open) => !open)}
        >
          Tools ({selectedTools.length})
        </button>
        {toolsOpen ? (
          <div className="tools-menu">
            {available.map((name) => (
              <label key={name} className="tool-option">
                <input
                  type="checkbox"
                  checked={selectedTools.includes(name)}
                  disabled={settings.saving}
                  onChange={() => toggleTool(name)}
                />
                <span>{name}</span>
              </label>
            ))}
            {selectedTools.length === 1 && selectedTools.includes(available[0] ?? "") ? (
              <p className="tools-hint">At least one tool has to stay enabled.</p>
            ) : null}
          </div>
        ) : null}
      </div>

      {settings.models?.isScoped ? (
        <span className="setting-note" title="picro was started with a model scope">
          scoped models
        </span>
      ) : null}

      {settings.error ? (
        <div className="settings-error" role="alert">
          <span>{settings.error}</span>
          <button type="button" onClick={settings.clearError}>
            Dismiss
          </button>
        </div>
      ) : null}
    </div>
  );
}

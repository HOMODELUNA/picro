/**
 * The settings panel: session defaults from the server, appearance from the
 * browser.
 *
 * The two halves are shown together because a user thinks of them together, but
 * they are saved in different places and the panel says so. Only settings picro
 * implements appear: an empty section with a "coming soon" note would be a
 * promise the project cannot keep today.
 */

import type { Appearance, AppearanceStore, ChatWidth, FontSize, Theme } from "@/hooks/useAppearance";
import type { PreferenceState } from "@/hooks/usePreferences";

const THEMES: Array<{ value: Theme; label: string }> = [
  { value: "system", label: "System" },
  { value: "dark", label: "Dark" },
  { value: "light", label: "Light" },
];

const SIZES: Array<{ value: FontSize; label: string }> = [
  { value: "compact", label: "Compact" },
  { value: "normal", label: "Normal" },
  { value: "large", label: "Large" },
];

const WIDTHS: Array<{ value: ChatWidth; label: string }> = [
  { value: "narrow", label: "Narrow" },
  { value: "normal", label: "Normal" },
  { value: "wide", label: "Wide" },
];

export function SettingsPanel({
  preferences,
  appearance,
}: {
  preferences: PreferenceState;
  appearance: AppearanceStore;
}) {
  const settings = preferences.settings;
  const current = appearance.appearance;

  return (
    <div className="settings-panel-wrap">
      <button
        type="button"
        className="settings-toggle"
        aria-expanded={preferences.open}
        onClick={preferences.toggle}
      >
        Settings
      </button>

      {preferences.open ? (
        <div className="settings-panel" role="dialog" aria-label="Settings">
          <header className="settings-head">
            <h2>Settings</h2>
            <button type="button" className="settings-close" onClick={preferences.close}>
              Close
            </button>
          </header>

          <section className="settings-section">
            <h3>Appearance</h3>
            <p className="settings-note">Kept in this browser.</p>

            <label className="settings-row">
              <span>Theme</span>
              <select
                value={current.theme}
                onChange={(event) => appearance.setAppearance({ theme: event.target.value as Theme })}
              >
                {THEMES.map((theme) => (
                  <option key={theme.value} value={theme.value}>
                    {theme.label}
                  </option>
                ))}
              </select>
            </label>

            <label className="settings-row">
              <span>Font size</span>
              <select
                value={current.fontSize}
                onChange={(event) =>
                  appearance.setAppearance({ fontSize: event.target.value as FontSize })
                }
              >
                {SIZES.map((size) => (
                  <option key={size.value} value={size.value}>
                    {size.label}
                  </option>
                ))}
              </select>
            </label>

            <label className="settings-row">
              <span>Chat width</span>
              <select
                value={current.chatWidth}
                onChange={(event) =>
                  appearance.setAppearance({ chatWidth: event.target.value as ChatWidth })
                }
              >
                {WIDTHS.map((width) => (
                  <option key={width.value} value={width.value}>
                    {width.label}
                  </option>
                ))}
              </select>
            </label>
          </section>

          <section className="settings-section">
            <h3>Session defaults</h3>
            <p className="settings-note">
              Saved in picro's settings file, so the terminal and the Web UI agree.
            </p>

            <label className="settings-row">
              <span>Default model</span>
              <input
                type="text"
                value={settings?.defaultModel ?? ""}
                placeholder="no default (use the server's)"
                disabled={preferences.saving}
                onChange={(event) =>
                  void preferences.save({ defaultModel: event.target.value || null })
                }
              />
            </label>

            <label className="settings-row">
              <span>Default thinking level</span>
              <select
                value={settings?.defaultThinkingLevel ?? ""}
                disabled={preferences.saving || preferences.levels.length === 0}
                onChange={(event) =>
                  void preferences.save({
                    defaultThinkingLevel: event.target.value || null,
                  })
                }
              >
                <option value="">no default</option>
                {preferences.levels.map((level) => (
                  <option key={level} value={level}>
                    {level}
                  </option>
                ))}
              </select>
            </label>

            <div className="settings-row settings-row-tools">
              <span>Tool preset</span>
              <div className="settings-tools">
                {preferences.available.map((name) => (
                  <label key={name} className="tool-option">
                    <input
                      type="checkbox"
                      checked={(settings?.defaultTools ?? preferences.available).includes(name)}
                      disabled={preferences.saving}
                      onChange={(event) => {
                        const next = new Set(
                          settings?.defaultTools ?? preferences.available,
                        );
                        if (event.target.checked) {
                          next.add(name);
                        } else {
                          next.delete(name);
                        }
                        void preferences.save({ defaultTools: [...next] });
                      }}
                    />
                    <span>{name}</span>
                  </label>
                ))}
              </div>
            </div>

            <label className="settings-row">
              <span>Hide thinking blocks</span>
              <input
                type="checkbox"
                checked={settings?.hideThinkingBlock ?? false}
                disabled={preferences.saving}
                onChange={(event) =>
                  void preferences.save({ hideThinkingBlock: event.target.checked })
                }
              />
            </label>
          </section>

          {preferences.error ? (
            <div className="settings-error" role="alert">
              <span>{preferences.error}</span>
              <button type="button" onClick={preferences.clearError}>
                Dismiss
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export type { Appearance, PreferenceState };

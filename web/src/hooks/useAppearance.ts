/**
 * Appearance preferences, kept in the browser.
 *
 * Theme, font size, and chat width describe the viewer, not the project: sending
 * them to the server would let one device overwrite another's choice, and two
 * tabs on the same session would fight over it. They are stored locally and
 * applied as CSS custom properties, so a change is visible immediately and a
 * reload restores it.
 */

import { useCallback, useEffect, useState } from "react";

/** The stored key, versioned so a later change can migrate rather than guess. */
const STORAGE_KEY = "picro.appearance.v1";

export type Theme = "dark" | "light" | "system";
export type FontSize = "compact" | "normal" | "large";
export type ChatWidth = "narrow" | "normal" | "wide";

export type Appearance = {
  theme: Theme;
  fontSize: FontSize;
  chatWidth: ChatWidth;
};

/** What a fresh browser gets. */
export const DEFAULT_APPEARANCE: Appearance = {
  theme: "system",
  fontSize: "normal",
  chatWidth: "normal",
};

/** The font size each choice applies, in pixels. */
const FONT_PIXELS: Record<FontSize, string> = {
  compact: "14px",
  normal: "16px",
  large: "18px",
};

/** The maximum chat column width each choice applies. */
const WIDTH_REM: Record<ChatWidth, string> = {
  narrow: "40rem",
  normal: "52rem",
  wide: "72rem",
};

/** Read the stored appearance, falling back to the defaults field by field. */
export function readAppearance(storage: Pick<Storage, "getItem"> | null = safeStorage()): Appearance {
  if (!storage) {
    return DEFAULT_APPEARANCE;
  }
  let raw: unknown;
  try {
    const text = storage.getItem(STORAGE_KEY);
    if (!text) {
      return DEFAULT_APPEARANCE;
    }
    raw = JSON.parse(text);
  } catch {
    // A corrupt entry is not worth an error: the defaults are usable.
    return DEFAULT_APPEARANCE;
  }
  const record = (raw ?? {}) as Partial<Record<keyof Appearance, unknown>>;
  return {
    theme: isOneOf(record.theme, ["dark", "light", "system"]) ?? DEFAULT_APPEARANCE.theme,
    fontSize: isOneOf(record.fontSize, ["compact", "normal", "large"]) ?? DEFAULT_APPEARANCE.fontSize,
    chatWidth: isOneOf(record.chatWidth, ["narrow", "normal", "wide"]) ?? DEFAULT_APPEARANCE.chatWidth,
  };
}

function isOneOf<T extends string>(value: unknown, allowed: readonly T[]): T | null {
  return typeof value === "string" && (allowed as readonly string[]).includes(value)
    ? (value as T)
    : null;
}

function safeStorage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    // Private mode can throw on access; the defaults still work.
    return null;
  }
}

/**
 * Apply an appearance to the document.
 *
 * `data-theme` selects the palette; the two length properties drive the layout.
 * `system` follows the OS by resolving the media query once, which is enough
 * because the page re-applies on the next change.
 */
export function applyAppearance(
  appearance: Appearance,
  root: HTMLElement = document.documentElement,
  prefersDark = typeof window !== "undefined" && window.matchMedia
    ? window.matchMedia("(prefers-color-scheme: dark)").matches
    : true,
): void {
  const theme = appearance.theme === "system" ? (prefersDark ? "dark" : "light") : appearance.theme;
  root.dataset.theme = theme;
  root.style.setProperty("--font-size-base", FONT_PIXELS[appearance.fontSize]);
  root.style.setProperty("--chat-max-width", WIDTH_REM[appearance.chatWidth]);
}

export type AppearanceStore = {
  appearance: Appearance;
  setAppearance: (next: Partial<Appearance>) => void;
  reset: () => void;
};

export function useAppearance(): AppearanceStore {
  const [appearance, set] = useState<Appearance>(() => readAppearance());

  // The first apply happens after mount so the document exists, and every
  // change re-applies rather than reloading.
  useEffect(() => {
    applyAppearance(appearance);
    try {
      safeStorage()?.setItem(STORAGE_KEY, JSON.stringify(appearance));
    } catch {
      // A browser that refuses to store still shows the chosen appearance for
      // this page; there is no error worth showing for it.
    }
  }, [appearance]);

  const setAppearance = useCallback((next: Partial<Appearance>) => {
    set((previous) => ({ ...previous, ...next }));
  }, []);

  const reset = useCallback(() => set(DEFAULT_APPEARANCE), []);

  return { appearance, setAppearance, reset };
}

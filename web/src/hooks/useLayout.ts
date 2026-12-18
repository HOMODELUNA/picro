/**
 * The sizes of the panes the user dragged.
 *
 * Like the appearance, these describe this browser's window rather than the
 * project: they are stored locally and applied as inline sizes, so a reload
 * restores the layout without the server knowing anything about it. A pane that
 * has never been dragged keeps its CSS default.
 */

import { useCallback, useEffect, useState } from "react";

/** The stored key, versioned so a later change can migrate rather than guess. */
const STORAGE_KEY = "picro.layout.v1";

export type LayoutSizes = {
  /** The session list's height in pixels, or `null` for the CSS default. */
  sessionsHeight: number | null;
  /** The right panel's width in pixels, or `null` for the CSS default. */
  rightWidth: number | null;
};

export const DEFAULT_LAYOUT: LayoutSizes = {
  sessionsHeight: null,
  rightWidth: null,
};

/** The smallest a pane may be dragged to, in pixels. */
export const MIN_SESSIONS = 96;
export const MIN_FILES = 96;
export const MIN_RIGHT = 320;
export const MIN_CHAT = 384;
/** The left column's width, which the middle column shares the rest with. */
export const LEFT_COLUMN = 272;

/** The session list's height on a window that has never been dragged. */
export function defaultSessionsHeight(viewportHeight: number): number {
  return Math.round(viewportHeight / 2);
}

/** The right panel's width on a window that has never been dragged. */
export function defaultRightWidth(viewportWidth: number): number {
  // The CSS default is `clamp(24rem, 42vw, 46rem)`; the numbers are repeated
  // here so the drag handle knows the same value the browser drew.
  return Math.round(Math.min(736, Math.max(384, viewportWidth * 0.42)));
}

/** A height clamped between the two halves' minimums. */
export function clampSessionsHeight(value: number, viewportHeight: number): number {
  const max = Math.max(MIN_SESSIONS, viewportHeight - MIN_FILES);
  return Math.round(Math.min(Math.max(value, MIN_SESSIONS), max));
}

/** A width clamped between the panel's minimum and the middle column's. */
export function clampRightWidth(value: number, viewportWidth: number): number {
  const max = Math.max(MIN_RIGHT, viewportWidth - LEFT_COLUMN - MIN_CHAT);
  return Math.round(Math.min(Math.max(value, MIN_RIGHT), max));
}

function safeStorage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    // Private mode can throw on access; the defaults still work.
    return null;
  }
}

function sizeOf(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.round(value)
    : null;
}

/** Read the stored layout, falling back to the defaults field by field. */
export function readLayout(storage: Pick<Storage, "getItem"> | null = safeStorage()): LayoutSizes {
  if (!storage) {
    return DEFAULT_LAYOUT;
  }
  let raw: unknown;
  try {
    const text = storage.getItem(STORAGE_KEY);
    if (!text) {
      return DEFAULT_LAYOUT;
    }
    raw = JSON.parse(text);
  } catch {
    // A corrupt entry is not worth an error: the defaults are usable.
    return DEFAULT_LAYOUT;
  }
  const record = (raw ?? {}) as Partial<Record<keyof LayoutSizes, unknown>>;
  return {
    sessionsHeight: sizeOf(record.sessionsHeight),
    rightWidth: sizeOf(record.rightWidth),
  };
}

export type LayoutStore = LayoutSizes & {
  setSessionsHeight: (value: number | null) => void;
  setRightWidth: (value: number | null) => void;
};

/** The window's size, kept current so the panes can be clamped to it. */
export function useViewport(): { width: number; height: number } {
  const [size, setSize] = useState(() => ({
    width: typeof window === "undefined" ? 0 : window.innerWidth,
    height: typeof window === "undefined" ? 0 : window.innerHeight,
  }));

  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const onResize = () => setSize({ width: window.innerWidth, height: window.innerHeight });
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  return size;
}

export function useLayoutSizes(): LayoutStore {
  const [sizes, setSizes] = useState<LayoutSizes>(() => readLayout());

  useEffect(() => {
    try {
      safeStorage()?.setItem(STORAGE_KEY, JSON.stringify(sizes));
    } catch {
      // A browser that refuses to store still keeps the layout for this page.
    }
  }, [sizes]);

  const setSessionsHeight = useCallback((value: number | null) => {
    setSizes((previous) => ({ ...previous, sessionsHeight: value }));
  }, []);

  const setRightWidth = useCallback((value: number | null) => {
    setSizes((previous) => ({ ...previous, rightWidth: value }));
  }, []);

  return { ...sizes, setSessionsHeight, setRightWidth };
}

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
  /** The Git panel's height in pixels, or `null` for the CSS default. */
  gitHeight: number | null;
  /** The right panel's width in pixels, or `null` for the CSS default. */
  rightWidth: number | null;
};

export const DEFAULT_LAYOUT: LayoutSizes = {
  sessionsHeight: null,
  gitHeight: null,
  rightWidth: null,
};

/** The smallest a pane may be dragged to, in pixels. */
export const MIN_SESSIONS = 96;
export const MIN_FILES = 96;
export const MIN_GIT = 96;
export const MIN_RIGHT = 320;
export const MIN_CHAT = 384;
/** The left column's width, which the middle column shares the rest with. */
export const LEFT_COLUMN = 272;

/** The session list's height on a window that has never been dragged. */
export function defaultSessionsHeight(viewportHeight: number): number {
  return Math.round(viewportHeight / 2);
}

/**
 * The Git panel's height on a window that has never been dragged.
 *
 * A fifth of the column would show two changed files and nothing more, and half
 * of it would leave the file tree a single row; a bit over a quarter fits a
 * short list of changes while the sessions and the tree keep the room they had.
 */
export function defaultGitHeight(viewportHeight: number): number {
  return Math.round(Math.min(320, Math.max(140, viewportHeight * 0.28)));
}

/** The right panel's width on a window that has never been dragged. */
export function defaultRightWidth(viewportWidth: number): number {
  // The CSS default is `clamp(24rem, 42vw, 46rem)`; the numbers are repeated
  // here so the drag handle knows the same value the browser drew.
  return Math.round(Math.min(736, Math.max(384, viewportWidth * 0.42)));
}

/**
 * A height clamped between its pane's minimum and what the panes below it need.
 *
 * `reserved` is the height of the panes that share the column and are already
 * fixed: the Git panel when the session list is dragged, and the session list
 * when the Git panel is. What is left of the column is the file tree's.
 */
export function clampSessionsHeight(
  value: number,
  viewportHeight: number,
  reserved = 0,
): number {
  const max = Math.max(MIN_SESSIONS, viewportHeight - MIN_FILES - reserved);
  return Math.round(Math.min(Math.max(value, MIN_SESSIONS), max));
}

/** A height clamped so the file tree above keeps `MIN_FILES` to itself. */
export function clampGitHeight(
  value: number,
  viewportHeight: number,
  sessionsHeight = 0,
): number {
  const max = Math.max(MIN_GIT, viewportHeight - MIN_FILES - sessionsHeight);
  return Math.round(Math.min(Math.max(value, MIN_GIT), max));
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
    gitHeight: sizeOf(record.gitHeight),
    rightWidth: sizeOf(record.rightWidth),
  };
}

export type LayoutStore = LayoutSizes & {
  setSessionsHeight: (value: number | null) => void;
  setGitHeight: (value: number | null) => void;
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

/**
 * The rendered height of an element, kept current.
 *
 * The Git panel is as tall as its own contents until the user drags it — a
 * folder that is not a repository is a header and a line — so the divider on its
 * edge has to know where that edge ended up. The hook returns the ref to put on
 * the element and the measured height; a window with no layout (the tests, or
 * before the first measurement) answers `null`, and the caller falls back to the
 * height it would use otherwise.
 */
export function useElementHeight<T extends HTMLElement>(): [
  (node: T | null) => void,
  number | null,
] {
  const [element, setElement] = useState<T | null>(null);
  const [height, setHeight] = useState<number | null>(null);

  useEffect(() => {
    if (!element) {
      return;
    }
    const measure = () => {
      const next = Math.round(element.getBoundingClientRect().height);
      if (next > 0) {
        setHeight((previous) => (previous === next ? previous : next));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    // Contents that load or change height move the divider with them, so its
    // position is never a stale guess at where the panel ends.
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [element]);

  return [setElement, height];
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

  const setGitHeight = useCallback((value: number | null) => {
    setSizes((previous) => ({ ...previous, gitHeight: value }));
  }, []);

  const setRightWidth = useCallback((value: number | null) => {
    setSizes((previous) => ({ ...previous, rightWidth: value }));
  }, []);

  return { ...sizes, setSessionsHeight, setGitHeight, setRightWidth };
}

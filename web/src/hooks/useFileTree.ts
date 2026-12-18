/**
 * The file tree of the open project.
 *
 * Directories load their children when opened, not up front: a project with ten
 * thousand files should cost nothing until someone looks. The index endpoint is
 * used for search, which does need the whole list.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { describe } from "@/hooks/useAgentSession";
import { resolveDocLink } from "@/lib/links";
import { listFiles, readFile, readFileIndex } from "@/api/client";
import type { FileContents, FileEntry } from "@/api/types";

/** A directory whose children are known. */
export type LoadedDirectory = {
  entries: FileEntry[];
  loading: boolean;
  error: string | null;
};

/** A document opened from a link inside the previewed file. */
export type DocTab = {
  /** The path below the project root, which is the tab's key and title. */
  path: string;
  contents: FileContents | null;
  error: string | null;
  loading: boolean;
};

export type FileTree = {
  /** The folder the tree is rooted at, as the server names it. */
  root: string;
  /** Loaded directories, by their path below the root. */
  directories: Record<string, LoadedDirectory>;
  /** Paths the user has expanded. */
  expanded: Set<string>;
  /** The file being previewed, if any. */
  preview: FileContents | null;
  /** A preview request failed. */
  previewError: string | null;
  loadingPreview: boolean;
  /** Documents opened by following a link, in the order they were opened. */
  docs: DocTab[];
  /** Follow a link from a previewed document to another file of the project. */
  openLinkedFile: (from: string, href: string) => Promise<void>;
  /** Close one of the linked documents. */
  closeDoc: (path: string) => void;
  open: (path: string) => Promise<void>;
  collapse: (path: string) => void;
  previewFile: (path: string) => Promise<void>;
  closePreview: () => void;
  /** Every indexed file, for the search box; loaded on first search. */
  search: (query: string) => Promise<void>;
  results: FileEntry[] | null;
  clearSearch: () => void;
};

/** The parent of a path, or "" for a top-level entry. */
export function parentOf(path: string): string {
  const index = path.lastIndexOf("/");
  return index === -1 ? "" : path.slice(0, index);
}

/** The last segment of a path. */
export function nameOf(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/**
 * Read and navigate the project's files.
 *
 * `root` changes when the session's folder does, which resets the tree: showing
 * one project's files under another project's heading would be a lie about what
 * the session can read. `enabled` is false in a build without the file explorer,
 * which must not make a single request for a feature it does not have.
 */
export function useFileTree(root: string, enabled = true): FileTree {
  const [rootPath, setRootPath] = useState(root);
  const [directories, setDirectories] = useState<Record<string, LoadedDirectory>>({});
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<FileContents | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [results, setResults] = useState<FileEntry[] | null>(null);
  const [docs, setDocs] = useState<DocTab[]>([]);
  const index = useRef<FileEntry[] | null>(null);
  const mounted = useRef(true);

  const load = useCallback(async (path: string) => {
    setDirectories((previous) => ({
      ...previous,
      [path]: { entries: previous[path]?.entries ?? [], loading: true, error: null },
    }));
    try {
      const listing = await listFiles(path, root);
      if (!mounted.current) {
        return;
      }
      if (path === "" && listing.path) {
        setRootPath(listing.path);
      }
      setDirectories((previous) => ({
        ...previous,
        [path]: { entries: listing.entries, loading: false, error: null },
      }));
    } catch (cause) {
      if (mounted.current) {
        setDirectories((previous) => ({
          ...previous,
          [path]: { entries: [], loading: false, error: describe(cause) },
        }));
      }
    }
  }, [root]);

  // A different folder is a different tree.
  useEffect(() => {
    mounted.current = true;
    setRootPath(root);
    if (!enabled) {
      return () => {
        mounted.current = false;
      };
    }
    setDirectories({});
    setExpanded(new Set());
    setPreview(null);
    setPreviewError(null);
    setDocs([]);
    setResults(null);
    index.current = null;
    void load("");
    return () => {
      mounted.current = false;
    };
  }, [root, load, enabled]);

  const open = useCallback(
    async (path: string) => {
      setExpanded((previous) => new Set(previous).add(path));
      if (!directories[path]?.entries.length) {
        await load(path);
      }
    },
    [directories, load],
  );

  const collapse = useCallback((path: string) => {
    setExpanded((previous) => {
      const next = new Set(previous);
      next.delete(path);
      return next;
    });
  }, []);

  const previewFile = useCallback(async (path: string) => {
    setLoadingPreview(true);
    setPreviewError(null);
    try {
      const contents = await readFile(path, root);
      if (mounted.current) {
        setPreview(contents);
      }
    } catch (cause) {
      if (mounted.current) {
        // A refused preview is worth showing plainly: it is usually a size or
        // permission boundary, not a bug.
        setPreview(null);
        setPreviewError(describe(cause));
      }
    } finally {
      if (mounted.current) {
        setLoadingPreview(false);
      }
    }
  }, [root]);

  const closePreview = useCallback(() => {
    setPreview(null);
    setPreviewError(null);
  }, []);

  /**
   * Follow a link in the previewed document.
   *
   * The link is written the way a reader of the file would write it, so it is
   * resolved against the document that contains it. A link that leaves the
   * project is not ours to open, and the browser is left to handle it.
   */
  const openLinkedFile = useCallback(
    async (from: string, href: string) => {
      const path = resolveDocLink(from, href);
      if (!path) {
        return;
      }
      setDocs((previous) =>
        previous.some((doc) => doc.path === path)
          ? previous
          : [...previous, { path, contents: null, error: null, loading: true }],
      );
      try {
        const contents = await readFile(path, root);
        if (!mounted.current) {
          return;
        }
        setDocs((previous) =>
          previous.map((doc) =>
            doc.path === path ? { ...doc, contents, error: null, loading: false } : doc,
          ),
        );
      } catch (cause) {
        if (mounted.current) {
          setDocs((previous) =>
            previous.map((doc) =>
              doc.path === path
                ? { ...doc, contents: null, error: describe(cause), loading: false }
                : doc,
            ),
          );
        }
      }
    },
    [root],
  );

  const closeDoc = useCallback((path: string) => {
    setDocs((previous) => previous.filter((doc) => doc.path !== path));
  }, []);

  const search = useCallback(
    async (query: string) => {
      const trimmed = query.trim().toLowerCase();
      if (!trimmed) {
        setResults(null);
        return;
      }
      if (!index.current) {
        try {
          const loaded = await readFileIndex();
          index.current = loaded.entries
            .filter((entry) => !entry.isDir)
            .map((entry) => ({
              name: entry.name,
              path: entry.path,
              isDir: entry.isDir,
              escaping: false,
              size: 0,
            }));
        } catch (cause) {
          if (mounted.current) {
            setResults([]);
            setPreviewError(describe(cause));
          }
          return;
        }
      }
      const matches = index.current
        .filter((entry) => entry.path.toLowerCase().includes(trimmed))
        .slice(0, 100);
      if (mounted.current) {
        setResults(matches);
      }
    },
    [],
  );

  const clearSearch = useCallback(() => setResults(null), []);

  return {
    root: rootPath,
    directories,
    expanded,
    preview,
    previewError,
    loadingPreview,
    docs,
    openLinkedFile,
    closeDoc,
    open,
    collapse,
    previewFile,
    closePreview,
    search,
    results,
    clearSearch,
  };
}

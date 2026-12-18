/**
 * What this build of picro can do, in one place.
 *
 * The page must not offer an entry whose route answers `501`, and must not hide
 * one that works. Both decisions come from here: a panel, a link, and a route all
 * ask `capabilities.supports(...)` rather than testing their own flag, so adding a
 * feature is a change to this file plus its component, and nothing else.
 *
 * The server publishes the same list at `GET /api/capabilities`. It is the
 * authority — a build of picro without the file explorer is the one that decides —
 * so the local list is a fallback for the first paint and for an older server.
 */

/** A feature this build does not have. */
export type MissingCapability = {
  key: string;
  /** The product name a message uses. */
  name: string;
  /** The API paths it would serve. */
  paths: string[];
};

/** What the server reports. */
export type CapabilitiesResponse = {
  supported: Array<{ key: string; description: string }>;
  unsupported: MissingCapability[];
  product: string;
};

/**
 * What this build supports.
 *
 * Written out rather than derived from routes, because the page has to render
 * before any request completes: an entry that appears and then disappears is
 * worse than one that arrives a moment late.
 *
 * `files` and `git` are deliberately absent: their panels fetch on mount, so
 * listing them here would make a build without them send requests for a feature
 * it does not have. The page mounts either panel only once the server has
 * confirmed it, which the missing list below allows for an older server.
 */
export const SUPPORTED: readonly string[] = [
  "chat",
  "sessions",
  "models",
  "tools",
  "projects",
  "settings",
  "appearance",
  "capabilities",
  "terminal",
];

/** The features this build lacks, with the routes and panels they would own. */
export const MISSING: readonly MissingCapability[] = [
  { key: "files", name: "The file explorer", paths: ["/api/files", "/api/file-index"] },
  { key: "git", name: "Git integration", paths: ["/api/git", "/api/worktrees"] },
  { key: "mcp", name: "MCP", paths: ["/api/mcp"] },
  { key: "plugins", name: "Plugins", paths: ["/api/plugins"] },
  { key: "skills", name: "The skills panel", paths: ["/api/skills"] },
  { key: "subagents", name: "Subagents", paths: ["/api/subagents"] },
  { key: "web-plugins", name: "Web cards", paths: ["/api/web-plugins"] },
  { key: "web-auth", name: "Web authentication", paths: ["/api/auth", "/api/web-auth"] },
  { key: "push", name: "Web push", paths: ["/api/push"] },
  { key: "app-update", name: "App updates", paths: ["/api/app-update"] },
];

/** The page routes that a missing capability would own. */
export const MISSING_ROUTES: Record<string, string> = {
  files: "/files",
  git: "/git",
  mcp: "/settings/mcp",
  plugins: "/settings/plugins",
  skills: "/settings/skills",
  subagents: "/settings/subagents",
};

/** Whether this build supports `key`. */
export function supports(key: string): boolean {
  return SUPPORTED.includes(key);
}

/** The missing capability a URL path belongs to, if any. */
export function missingRouteFor(pathname: string): MissingCapability | null {
  for (const [key, route] of Object.entries(MISSING_ROUTES)) {
    if (pathname === route || pathname.startsWith(`${route}/`)) {
      const capability = MISSING.find((entry) => entry.key === key);
      if (capability) {
        return capability;
      }
    }
  }
  return null;
}

/** The missing capability an API path belongs to, if any. */
export function missingApiFor(path: string): MissingCapability | null {
  return (
    MISSING.find((capability) =>
      capability.paths.some(
        (prefix) => path === prefix || path.startsWith(`${prefix}/`),
      ),
    ) ?? null
  );
}

/**
 * Whether an API failure means "not in this build" rather than "broken".
 *
 * A page that treats the two the same either shows an error for a feature it
 * knows it lacks, or hides an entry because a request failed.
 */
export function isUnsupported(failure: { status: number; code?: string }): boolean {
  return failure.status === 501 || failure.code === "unsupported";
}

/**
 * Where a Markdown link inside a file preview points.
 *
 * A README is written for a reader sitting in its own folder: `docs/guide.md`,
 * `./next.md`, `../README.md`. Those name files in the project, and the Web UI
 * opens them in the panel rather than in a new page. Anything else — an `https:`
 * address, a `mailto:`, a bare `#heading` — is not a document this project holds,
 * so it is left to the browser.
 */

/** A path below the project root, or `null` when the link is not one. */
export function resolveDocLink(fromPath: string, href: string): string | null {
  const trimmed = href.trim();
  if (!trimmed || trimmed.startsWith("#")) {
    return null;
  }
  // A query or fragment names a place inside a document, not another document.
  const withoutSuffix = trimmed.split(/[?#]/, 1)[0];
  if (!withoutSuffix) {
    return null;
  }
  // A scheme means the link leaves the project: `https:`, `mailto:`, `file:`.
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(withoutSuffix)) {
    return null;
  }
  let decoded = withoutSuffix;
  try {
    decoded = decodeURIComponent(withoutSuffix);
  } catch {
    // A link with a broken escape is still a path; use it as written.
  }

  // A leading slash is the project root, the way a site's absolute path is.
  const base = decoded.startsWith("/") ? [] : fromPath.split("/").slice(0, -1);
  const segments = [...base];
  for (const part of decoded.split("/")) {
    if (part === "" || part === ".") {
      continue;
    }
    if (part === "..") {
      // Above the project root is not a document this page can show.
      if (segments.length === 0) {
        return null;
      }
      segments.pop();
      continue;
    }
    segments.push(part);
  }
  return segments.length === 0 ? null : segments.join("/");
}

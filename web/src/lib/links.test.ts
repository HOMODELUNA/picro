import { describe, expect, it } from "vitest";

import { resolveDocLink } from "./links";

describe("resolveDocLink", () => {
  it("resolves a relative link against the document that contains it", () => {
    expect(resolveDocLink("README.md", "docs/guide.md")).toBe("docs/guide.md");
    expect(resolveDocLink("docs/guide.md", "next.md")).toBe("docs/next.md");
    expect(resolveDocLink("docs/guide.md", "./next.md")).toBe("docs/next.md");
    expect(resolveDocLink("docs/a/b.md", "../c.md")).toBe("docs/c.md");
    expect(resolveDocLink("README.md", "/docs/guide.md")).toBe("docs/guide.md");
  });

  it("drops a query or a fragment, which names a place not a document", () => {
    expect(resolveDocLink("README.md", "docs/guide.md#install")).toBe("docs/guide.md");
    expect(resolveDocLink("README.md", "docs/guide.md?plain=1")).toBe("docs/guide.md");
  });

  it("decodes an escaped path", () => {
    expect(resolveDocLink("README.md", "docs/my%20guide.md")).toBe("docs/my guide.md");
  });

  it("leaves anything that is not a project file to the browser", () => {
    for (const href of [
      "https://example.com/docs",
      "http://example.com",
      "mailto:someone@example.com",
      "file:///etc/passwd",
      "#install",
      "",
      "   ",
    ]) {
      expect(resolveDocLink("README.md", href), href).toBeNull();
    }
  });

  it("refuses a path that climbs out of the project", () => {
    expect(resolveDocLink("README.md", "../secret.txt")).toBeNull();
    expect(resolveDocLink("docs/guide.md", "../../secret.txt")).toBeNull();
    // Inside the project, climbing is fine.
    expect(resolveDocLink("docs/a/b.md", "../../README.md")).toBe("README.md");
  });
});

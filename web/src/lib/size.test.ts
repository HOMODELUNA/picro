import { describe, expect, it } from "vitest";

import { formatSize, lineCount } from "./size";

describe("formatSize", () => {
  it("keeps bytes below a kilobyte and steps up after that", () => {
    expect(formatSize(0)).toBe("0 B");
    expect(formatSize(13)).toBe("13 B");
    expect(formatSize(1023)).toBe("1023 B");
    expect(formatSize(1024)).toBe("1.0 KB");
    expect(formatSize(2400)).toBe("2.3 KB");
    expect(formatSize(1024 * 1024)).toBe("1.0 MB");
    expect(formatSize(2.4 * 1024 * 1024)).toBe("2.4 MB");
  });

  it("says zero for a size it cannot trust", () => {
    expect(formatSize(-1)).toBe("0 B");
    expect(formatSize(Number.NaN)).toBe("0 B");
  });
});

describe("lineCount", () => {
  it("counts a trailing newline as the end of the last line, not a new one", () => {
    expect(lineCount("")).toBe(0);
    expect(lineCount("one")).toBe(1);
    expect(lineCount("one\ntwo")).toBe(2);
    expect(lineCount("one\ntwo\n")).toBe(2);
  });
});

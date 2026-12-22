import { describe, expect, it } from "vitest";

import {
  ARGUMENT_LINE_LIMIT,
  argumentLine,
  argumentTruncated,
  toolArgument,
} from "./tool-args";

describe("toolArgument", () => {
  it("picks the argument a call is summarized by", () => {
    expect(toolArgument({ path: "src/main.rs" })).toEqual({
      key: "path",
      text: "src/main.rs",
      line: "src/main.rs",
      truncated: false,
    });
    expect(toolArgument({ command: "ls -la" })?.line).toBe("ls -la");
    expect(toolArgument({ pattern: "fn main" })?.key).toBe("pattern");
    expect(toolArgument({ url: "https://pi.dev" })?.key).toBe("url");
  });

  it("prefers the path when a call carries more than one of them", () => {
    // A `read` with a range names both; the file is what the header says.
    expect(toolArgument({ path: "a.rs", offset: 10 })?.key).toBe("path");
  });

  it("ignores a blank value and keys it does not know", () => {
    expect(toolArgument({ path: "   ", command: "ls" })?.key).toBe("command");
    expect(toolArgument({ query: "x" })).toBeNull();
    expect(toolArgument(null)).toBeNull();
    expect(toolArgument("ls")).toBeNull();
  });

  it("offers the whole value when the header shows only part of it", () => {
    const command = "for f in src/*.rs; do\n  echo $f\ndone";
    const argument = toolArgument({ command });
    expect(argument?.line).toBe("for f in src/*.rs; do …");
    expect(argument?.truncated).toBe(true);
    // The value itself is untouched, so the card can show what was run.
    expect(argument?.text).toBe(command);
  });

  it("treats one very long line as not fitting either", () => {
    const command = "grep -n " + "x".repeat(ARGUMENT_LINE_LIMIT * 2) + " src/main.rs";
    const argument = toolArgument({ command });
    expect(argument?.truncated).toBe(true);
    expect(argument?.line.endsWith("…")).toBe(true);
    expect(argument?.line.length).toBe(ARGUMENT_LINE_LIMIT + 1);
    expect(argument?.text).toBe(command);
  });
});

describe("argumentLine", () => {
  it("shows a short one-line value as it is", () => {
    expect(argumentLine("ls -la")).toBe("ls -la");
  });

  it("shows only the first line of a multi-line value, marked as cut", () => {
    // The rest is not on the header line: an ellipsis says so rather than
    // letting the first line read as the whole command.
    expect(argumentLine("for f in *; do\n  echo $f\ndone")).toBe("for f in *; do …");
  });

  it("cuts a long line at the limit", () => {
    const long = "echo " + "x".repeat(200);
    const shown = argumentLine(long);
    expect(shown.endsWith("…")).toBe(true);
    expect(shown.length).toBe(121);
    // A long line that is also the first of several keeps both marks.
    expect(argumentLine(`${long}\necho done`).endsWith("… …")).toBe(true);
  });

  it("trims the value before looking at its lines", () => {
    expect(argumentLine("  ls -la  ")).toBe("ls -la");
  });
});

describe("argumentTruncated", () => {
  it("says whether the header would show less than the whole value", () => {
    expect(argumentTruncated("ls -la")).toBe(false);
    // A trailing newline is how a tool's argument often ends, not a second line.
    expect(argumentTruncated("ls -la\n")).toBe(false);
    expect(argumentTruncated("echo a\recho b")).toBe(true);
    expect(argumentTruncated("for f in *; do\n  echo $f\ndone")).toBe(true);
    expect(argumentTruncated("x".repeat(ARGUMENT_LINE_LIMIT + 1))).toBe(true);
    expect(argumentTruncated("x".repeat(ARGUMENT_LINE_LIMIT))).toBe(false);
  });
});

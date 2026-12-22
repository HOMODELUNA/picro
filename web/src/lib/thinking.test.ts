import { describe, expect, it } from "vitest";

import { thinkingPreview } from "./thinking";

describe("thinkingPreview", () => {
  it("keeps the first few sentences of the reasoning", () => {
    expect(
      thinkingPreview(
        "The test fails. Let me read the file. Then I will know what to change and how.",
      ),
    ).toBe("The test fails. Let me read the file.");
  });

  it("counts a sentence end only where the next word starts", () => {
    // A version and a file name are not sentence ends, so those two sentences
    // are not cut short at their decimal point or their dot.
    expect(thinkingPreview("Use 1.5 as the version. Then read main.rs before editing it.")).toBe(
      "Use 1.5 as the version. Then read main.rs before editing it.",
    );
  });

  it("finishes a run of terminators as one sentence", () => {
    expect(thinkingPreview("Does it? Really?! Then why did it pass at all?")).toBe(
      "Does it? Really?!",
    );
  });

  it("falls back to the leading run when there is no sentence end", () => {
    const text = "a".repeat(500);
    const preview = thinkingPreview(text);
    expect(preview.endsWith("…")).toBe(true);
    expect(preview.length).toBeLessThanOrEqual(161);
  });

  it("flattens a multi-line reasoning onto one line", () => {
    expect(thinkingPreview("First line\n\n- a **bold** point\n- another")).toBe(
      "First line - a **bold** point - another",
    );
  });

  it("leaves out the terminal escapes some models write", () => {
    expect(thinkingPreview("\u001b[31mthinking\u001b[0m about it")).toBe("thinking about it");
  });

  it("says nothing for reasoning that is empty or blank", () => {
    expect(thinkingPreview("")).toBe("");
    expect(thinkingPreview("   \n\t ")).toBe("");
  });

  it("keeps a whole short segment without an ellipsis", () => {
    expect(thinkingPreview("Just one thought.")).toBe("Just one thought.");
  });
});

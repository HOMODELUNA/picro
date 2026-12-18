/**
 * The context gauge in the footer.
 *
 * What is asserted is the reading: the numbers come from the server's estimate,
 * the bar's width is the percentage, and the colour changes at the 70% and 90%
 * thresholds. A session without a model window shows no gauge at all, because an
 * empty track would suggest the context is empty rather than unknown.
 */

import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { ContextGauge, fillLevel, formatTokens } from "@/components/ContextGauge";

describe("formatTokens", () => {
  it("shortens a count the way the status line does", () => {
    expect(formatTokens(0)).toBe("0");
    expect(formatTokens(300)).toBe("300");
    expect(formatTokens(1000)).toBe("1k");
    expect(formatTokens(1234)).toBe("1k");
    expect(formatTokens(12_345)).toBe("12k");
    expect(formatTokens(128_000)).toBe("128k");
    expect(formatTokens(1_200_000)).toBe("1.2M");
    // 999_500 rounds to 1000k, which reads as 1.0M instead.
    expect(formatTokens(999_500)).toBe("1.0M");
  });
});

describe("fillLevel", () => {
  it("warns past 70% and turns red past 90%", () => {
    expect(fillLevel(0)).toBe("ok");
    expect(fillLevel(70)).toBe("ok");
    expect(fillLevel(70.1)).toBe("warn");
    expect(fillLevel(90)).toBe("warn");
    expect(fillLevel(90.1)).toBe("danger");
  });
});

describe("ContextGauge", () => {
  it("shows the percentage and the window, and fills the bar to match", () => {
    render(
      <ContextGauge usage={{ tokens: 32_000, contextWindow: 128_000, percent: 25 }} />,
    );

    const gauge = screen.getByLabelText("Context usage");
    expect(gauge.textContent).toContain("25% / 128k");
    // The tooltip carries the exact token count, which the label abbreviates.
    expect(gauge.getAttribute("title")).toBe("32k / 128k tokens (25.0%)");

    const fill = gauge.querySelector(".context-fill") as HTMLElement;
    expect(fill.style.width).toBe("25%");
    expect(gauge.className).toContain("context-ok");
  });

  it("caps the bar at the full width even when the estimate passes the window", () => {
    render(
      <ContextGauge usage={{ tokens: 140_000, contextWindow: 128_000, percent: 109.4 }} />,
    );
    const gauge = screen.getByLabelText("Context usage");
    const fill = gauge.querySelector(".context-fill") as HTMLElement;
    expect(fill.style.width).toBe("100%");
    expect(gauge.className).toContain("context-danger");
  });

  it("turns amber and then red as the context fills", () => {
    const { rerender } = render(
      <ContextGauge usage={{ tokens: 100_000, contextWindow: 128_000, percent: 78.1 }} />,
    );
    expect(screen.getByLabelText("Context usage").className).toContain("context-warn");

    rerender(<ContextGauge usage={{ tokens: 120_000, contextWindow: 128_000, percent: 93.75 }} />);
    expect(screen.getByLabelText("Context usage").className).toContain("context-danger");
  });

  it("shows a question mark when the token count is unknown", () => {
    // After a compaction the count is unknown until the next reply; the window
    // is still known, so the gauge stays and says so.
    render(<ContextGauge usage={{ tokens: null, contextWindow: 200_000, percent: null }} />);
    const gauge = screen.getByLabelText("Context usage");
    expect(gauge.textContent).toContain("? / 200k");
    expect((gauge.querySelector(".context-fill") as HTMLElement).style.width).toBe("0%");
  });

  it("draws nothing when there is no window to fill", () => {
    const { container } = render(<ContextGauge usage={null} />);
    expect(container.textContent).toBe("");
    const { container: zero } = render(
      <ContextGauge usage={{ tokens: 0, contextWindow: 0, percent: null }} />,
    );
    expect(zero.textContent).toBe("");
  });
});

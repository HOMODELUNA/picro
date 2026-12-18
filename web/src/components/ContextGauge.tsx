/**
 * How full the model's context window is, in the footer.
 *
 * The number is the server's: picro estimates the next request the same way its
 * compaction threshold does, so the gauge and the point at which the session
 * compacts cannot disagree. The colour is the only judgement made here — the
 * same 70/90 split pi-web uses, because a context that is nearly full is worth
 * a glance before a turn fails on it.
 *
 * A session with no model, or a model without a window, draws nothing rather
 * than an empty track: a gauge that shows nothing is a gauge that lies.
 */

/** Compact token count: `300`, `1.2k`, `1.2m`. */
export function formatTokens(tokens: number): string {
  if (tokens >= 999_500) {
    return `${(tokens / 1_000_000).toFixed(1)}M`;
  }
  if (tokens >= 1000) {
    return `${Math.round(tokens / 1000)}k`;
  }
  return String(Math.round(tokens));
}

/** `warn` above 70%, `danger` above 90%: the thresholds pi-web colours with. */
export function fillLevel(percent: number): "ok" | "warn" | "danger" {
  if (percent > 90) {
    return "danger";
  }
  if (percent > 70) {
    return "warn";
  }
  return "ok";
}

export type ContextUsage = {
  tokens: number | null;
  contextWindow: number;
  percent: number | null;
};

export function ContextGauge({ usage }: { usage: ContextUsage | null | undefined }) {
  if (!usage || !usage.contextWindow) {
    return null;
  }
  const percent = usage.percent === null ? null : Math.max(0, usage.percent);
  const filled = percent === null ? 0 : Math.min(100, percent);
  const level = percent === null ? "ok" : fillLevel(percent);
  const tokens = usage.tokens === null ? "?" : formatTokens(usage.tokens);
  const window = formatTokens(usage.contextWindow);
  const label =
    percent === null
      ? `${tokens} / ${window} tokens`
      : `${tokens} / ${window} tokens (${percent.toFixed(1)}%)`;

  return (
    <span className={`context-gauge context-${level}`} title={label} aria-label="Context usage">
      <span className="context-track" aria-hidden="true">
        <span className="context-fill" style={{ width: `${filled}%` }} />
      </span>
      <span className="context-text">
        {percent === null ? `? / ${window}` : `${Math.round(percent)}% / ${window}`}
      </span>
    </span>
  );
}

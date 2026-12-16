import { useEffect, useState } from "react";

type Health = {
  status: string;
  version: string;
  webui: boolean;
};

export default function App() {
  const [health, setHealth] = useState<Health | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    fetch("/healthz")
      .then((response) => {
        if (!response.ok) {
          throw new Error(`health check failed with HTTP ${response.status}`);
        }
        return response.json() as Promise<Health>;
      })
      .then((value) => {
        if (active) {
          setHealth(value);
        }
      })
      .catch((reason: unknown) => {
        if (active) {
          setError(reason instanceof Error ? reason.message : String(reason));
        }
      });

    return () => {
      active = false;
    };
  }, []);

  return (
    <main className="placeholder">
      <p className="eyebrow">picro web ui</p>
      <h1>Web UI scaffolding is ready.</h1>
      <p className="lede">
        Static assets are served by the picro HTTP server. Chat, sessions, and
        model selection arrive in later tickets.
      </p>

      <section className="status" aria-live="polite">
        <h2>Server</h2>
        {error ? <p className="error">{error}</p> : null}
        {health ? (
          <dl>
            <dt>Status</dt>
            <dd>{health.status}</dd>
            <dt>Backend version</dt>
            <dd>{health.version}</dd>
            <dt>Web UI assets</dt>
            <dd>{health.webui ? "loaded" : "API-only"}</dd>
          </dl>
        ) : null}
        {!health && !error ? <p>Checking /healthz…</p> : null}
      </section>

      <footer>Web UI {__PICRO_WEB_VERSION__}</footer>
    </main>
  );
}

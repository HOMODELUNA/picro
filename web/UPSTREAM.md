# Web UI upstream notes

The `web/` project is the picro Web UI frontend.

- Upstream reference: pi-web `0.22.2` (see `wang/plan-webui.md`).
- Current state: ticket 01 scaffold only (Vite + React + TypeScript placeholder).
- No pi-web source files have been copied yet. When they are, record each copied
  file, its original path, and local modifications here, and keep the upstream
  MIT license notice with the copied code.

Build:

```bash
pnpm --dir web install
pnpm --dir web build
```

The server serves `web/dist` with:

```bash
picro --mode http --webui-assets web/dist
```

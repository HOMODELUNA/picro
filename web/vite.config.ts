import { fileURLToPath, URL } from "node:url";

import react from "@vitejs/plugin-react";
// `vitest/config` re-exports Vite's `defineConfig` with the `test` section typed.
import { defineConfig } from "vitest/config";

import pkg from "./package.json";

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  define: {
    __PICRO_WEB_VERSION__: JSON.stringify(pkg.version),
  },
  server: {
    port: 30142,
    proxy: {
      "/api": "http://127.0.0.1:30141",
      "/healthz": "http://127.0.0.1:30141",
    },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
  },
  test: {
    // The component tests drive the real page through React Testing Library, so
    // they need a DOM; the reducer tests do not care either way.
    environment: "jsdom",
    include: ["src/**/*.test.ts", "src/**/*.test.tsx"],
    setupFiles: ["src/test-setup.ts"],
  },
});

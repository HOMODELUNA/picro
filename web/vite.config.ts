import { fileURLToPath, URL } from "node:url";

import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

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
});

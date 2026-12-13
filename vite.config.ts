import path from "node:path";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig({
  // Tauri serves dist/ from its own protocol: relative asset URLs work anywhere.
  base: "./",
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { "@": path.resolve(import.meta.dirname, "src") },
  },
  // Keep the Rust compiler output visible in the terminal.
  clearScreen: false,
  server: {
    port: 1430,
    strictPort: true,
    host: host || false,
    watch: {
      // Never let the watcher crawl Rust sources, build output or screenshots.
      ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**", "**/docs/**", "**/.shots/**", "**/dist/**"],
    },
  },
  build: {
    outDir: "dist",
    // WebView2 (Chromium) is evergreen on Windows 10/11.
    target: "chrome120",
    sourcemap: false,
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
});

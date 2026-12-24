import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    strictPort: true,
    port: 1420,
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    target: process.env.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari13",
    minify: !process.env.TAURI_ENV_DEBUG ? "esbuild" : false,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
    rollupOptions: {
      output: {
        manualChunks(id) {
          const normalized = id.replace(/\\/g, "/");
          if (
            normalized.includes("/node_modules/react-dom/") ||
            normalized.includes("/node_modules/react/") ||
            normalized.includes("/node_modules/scheduler/")
          ) {
            return "vendor-react";
          }
          if (normalized.includes("/node_modules/@tauri-apps/")) {
            return "vendor-tauri";
          }
          if (normalized.includes("/src/conversations/")) {
            return "feature-conversations";
          }
          if (normalized.includes("/src/workbench/")) {
            return "feature-workbench";
          }
          if (normalized.includes("/src/tasks/")) {
            return "feature-tasks";
          }
          return undefined;
        },
      },
    },
  },
});

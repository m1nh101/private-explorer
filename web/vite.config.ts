import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Node global, declared here so the project needs no @types/node.
declare const process: { env: Record<string, string | undefined> };

// In dev, the Rust server runs on :7878 (or PE_API, set by run.ps1 from the config's
// `bind`) and Vite proxies the API to it.
const target = process.env.PE_API || "http://127.0.0.1:7878";

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      "/api": { target, changeOrigin: true },
    },
  },
  build: { outDir: "dist", emptyOutDir: true, chunkSizeWarningLimit: 800 },
});

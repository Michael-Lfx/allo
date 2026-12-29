import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { productionBoundary } from "../checks/production";

export default defineConfig({
  plugins: [react(), productionBoundary()],
  base: "./",
  publicDir: false,
  envDir: false,
  server: { host: "127.0.0.1", port: 1420, strictPort: true },
  preview: { host: "127.0.0.1", port: 1421, strictPort: true },
  build: { outDir: "dist", emptyOutDir: true, sourcemap: false },
});

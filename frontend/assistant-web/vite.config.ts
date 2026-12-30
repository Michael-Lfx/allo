import react from "@vitejs/plugin-react";
import tailwind from "@tailwindcss/postcss";
import { readFileSync } from "node:fs";
import { defineConfig, type Plugin } from "vite";
import { productionBoundary } from "../checks/production";

function themeBoot(): Plugin {
  let ref: string;
  let root: string;
  return {
    name: "flowy-theme-boot",
    configResolved(config) { root = config.root; },
    buildStart() {
      if (this.meta.watchMode) return;
      ref = this.emitFile({ type: "asset", name: "theme-boot.js",
        source: readFileSync(root + "/src/theme-boot.js", "utf8") });
    },
    transformIndexHtml(_html, ctx) {
      const path = ctx.bundle ? Object.values(ctx.bundle).find(asset =>
        asset.type === "asset" && asset.name === "theme-boot.js")?.fileName : "src/theme-boot.js";
      if (!path) throw Error("Missing theme bootstrap " + ref);
      return [{ tag: "script", attrs: { src: (ctx.bundle ? "./" : "/") + path }, injectTo: "head-prepend" }];
    },
  };
}

// Keep the same local WOFF2 requirement for KaTeX as for application typography.
const katexFonts={
  postcssPlugin:"flowy-katex-fonts",
  Once(root:{walkDecls:(name:string,visit:(declaration:{value:string})=>void)=>void}) {
    root.walkDecls("src",decl=>{
      const first=decl.value.split(",")[0];
      if (/KaTeX_[^)]*\.woff2["']?\)\s*format\(["']woff2["']\)/.test(first)) decl.value=first;
    });
  },
};

export default defineConfig({
  plugins: [react(), themeBoot(), productionBoundary()],
  css: { postcss: { plugins: [katexFonts,tailwind()] } },
  base: "./",
  worker: { format: "es" },
  publicDir: false,
  envDir: false,
  server: { host: "127.0.0.1", port: 1420, strictPort: true },
  preview: { host: "127.0.0.1", port: 1421, strictPort: true },
  build: { assetsInlineLimit: 0, outDir: "dist", emptyOutDir: true, sourcemap: false },
});

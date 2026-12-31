import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import type { Plugin } from "vite";
import { checkWorkspace, testOnly } from "./boundaries";

function reject(reason: string): never {
  throw new Error("B1-FE-04: " + reason);
}

// Inspect what Vite actually resolved, including aliases, linked packages and ?raw imports.
export function checkModule(id: string, root: string, importers: string[] = []) {
  if (id.startsWith("\0")) return; // Rollup virtual helpers
  const path = relative(root, id.split("?")[0]).replaceAll("\\", "/");
  const app = "flowy_apps/morning-brief/frontend/";
  const target = path.startsWith(app) ? "morning-brief" : /^frontend\/([^/]+)\//.exec(path)?.[1];
  for (const importer of importers) {
    const parent = relative(root, importer).replaceAll("\\", "/");
    const layer = parent.startsWith(app) ? "morning-brief" : /^frontend\/([^/]+)\//.exec(parent)?.[1];
    if (layer && layer !== "desktop-bridge" && path.includes("/@tauri-apps/")) {
      reject(parent + " imports Tauri through " + path);
    }
    if (layer && target && layer !== target && layer !== "assistant-web") {
      reject(parent + " crosses package boundary into " + path);
    }
  }
  if (testOnly.test(path) || path.startsWith("../") || /^[A-Za-z]:/.test(path)) {
    reject("non-production input " + path);
  }
  if (path.startsWith("node_modules/")) {
    if (/(^|\/)(@rome(-os)?\/|rome-web\/|electron\/|@tauri-apps\/plugin-)/.test(path)) {
      reject("unexpected SDK " + path);
    }
    return;
  }
  if (path === "frontend/assistant-web/index.html") return;
  if (path.startsWith(app) && /^[\w-]+\.(tsx?|css)$/.test(path.slice(app.length))) return;
  if (!/^frontend\/(assistant-web|desktop-bridge|design-system)\/src\//.test(path)) {
    reject("unregistered module " + path);
  }
}

export function checkAsset(name: string, contents: string, emitted: Set<string>) {
  if (name !== "index.html" && !/^assets\/[\w.-]+\.(js|css|woff2)$/.test(name)) reject(name);
  if (testOnly.test(name) || /contract-v1\.examples\.json|demo@example\.invalid|<synthetic-otp>|Offline contract preview|@rome(-os)?\/|fonts\.(googleapis|gstatic)\.com/i.test(contents)) {
    reject(name + " contains a fixture or upstream dependency");
  }
  if (name === "index.html") {
    if (/<(?:base|iframe|object|embed)\b|http-equiv\s*=\s*["']?refresh|<script\b(?![^>]*\bsrc\s*=)/i.test(contents)) {
      reject(name + " contains inline or embedded content");
    }
    const references = [...contents.matchAll(/\b(?:src|href)\s*=\s*["']?([^"'\s>]+)/gi)];
    for (const [, url] of references) {
      if (!url.startsWith("./assets/") || !emitted.has(url.slice(2))) {
        reject(name + " references an external or missing asset: " + url);
      }
    }
    if (!references.some(([, url]) => url.endsWith(".js"))) reject("missing entry in " + name);
  }
  if (/\.(css|html)$/.test(name) && /@import\b|url\(\s*["']?(?:[a-z]+:|\/\/)/i.test(contents)) {
    reject(name + " references a non-local stylesheet or resource");
  }
}

export function productionBoundary(): Plugin {
  let root: string;
  return {
    name: "flowy-b1",
    apply: "build",
    enforce: "post",
    configResolved(config) {
      root = resolve(config.root, "../..");
    },
    buildStart() {
      return checkWorkspace(root);
    },
    writeBundle(options, bundle) {
      const dir = resolve(options.dir!);
      for (const id of this.getModuleIds()) {
        const info = this.getModuleInfo(id);
        if (!info || info.isExternal) reject("external or unknown module " + id);
        checkModule(id, root, [...info.importers, ...info.dynamicImporters]);
      }

      const emitted = new Set(Object.keys(bundle));
      if (!emitted.has("index.html")) reject("no index.html");
      for (const file of readdirSync(dir, { recursive: true, withFileTypes: true })) {
        if (file.isDirectory()) continue;
        const path = join(file.parentPath, file.name);
        const name = relative(dir, path).replaceAll("\\", "/");
        if (!file.isFile() || !emitted.has(name)) {
          reject("unexpected build output " + name);
        }
        const bytes = readFileSync(path);
        if (name.endsWith(".woff2") && bytes.toString("ascii", 0, 4) !== "wOF2") reject(name);
        checkAsset(name, name.endsWith(".woff2") ? "" : bytes.toString(), emitted);
      }
    },
  };
}

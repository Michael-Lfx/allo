import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Cross-runtime (Bun + Node) direct-CLI entrypoint check.
 * Handles Bun's `import.meta.main` and Node's `process.argv[1]` with
 * case-insensitive path matching on Windows (drive-letter / path casing).
 */
export function isDirectRun(importMeta, argv1 = process.argv[1], platform = process.platform) {
  if (Boolean(importMeta?.main)) return true;
  if (!argv1 || !importMeta?.url) return false;
  const scriptPath = fileURLToPath(importMeta.url);
  const invokedPath = resolve(argv1);
  return platform === "win32"
    ? invokedPath.toLowerCase() === scriptPath.toLowerCase()
    : invokedPath === scriptPath;
}

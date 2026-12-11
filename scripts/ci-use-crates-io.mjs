import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// Pointing rsproxy-sparse at index.crates.io makes Cargo see two sources for the
// same crates-io registry identity and fail. Drop the replace-with chain instead
// so CI uses the built-in crates.io sparse index.
const SOURCE_BLOCK =
  /\[source\.crates-io\]\s*\r?\nreplace-with\s*=\s*"rsproxy-sparse"\s*\r?\n(?:\r?\n)?\[source\.rsproxy-sparse\]\s*\r?\nregistry\s*=\s*"sparse\+https:\/\/rsproxy\.cn\/index\/"\s*\r?\n?/m;

export function disableRsproxyMirror(toml) {
  if (!SOURCE_BLOCK.test(toml)) {
    throw new Error("expected rsproxy crates-io replace-with chain in .cargo/config.toml");
  }
  return toml.replace(SOURCE_BLOCK, "");
}

const scriptPath = fileURLToPath(import.meta.url);
const invokedPath = process.argv[1] ? resolve(process.argv[1]) : "";
const isDirectRun =
  Boolean(import.meta.main) ||
  (Boolean(invokedPath) &&
    (process.platform === "win32"
      ? invokedPath.toLowerCase() === scriptPath.toLowerCase()
      : invokedPath === scriptPath));

if (isDirectRun) {
  const root = join(dirname(scriptPath), "..");
  const path = process.argv[2] ? resolve(process.argv[2]) : join(root, ".cargo", "config.toml");
  writeFileSync(path, disableRsproxyMirror(readFileSync(path, "utf8")));
  console.log("disabled rsproxy crates-io mirror; using built-in crates.io");
}

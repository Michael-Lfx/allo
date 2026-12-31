import { spawnSync } from "node:child_process";
import { relative, resolve } from "node:path";

const [test, ...args] = process.argv.slice(2);
const harness = resolve(import.meta.dir, "../crates/flowy-pa-harness");
const threads = relative(harness, process.cwd()) === "" ? "3" : "1";
console.error("Rust test threads:", threads, "in", relative(resolve(import.meta.dir, ".."), process.cwd()));
const result = spawnSync(test, args, {
  env: { ...process.env, RUST_TEST_THREADS: threads },
  stdio: "inherit",
});
if (result.error) throw result.error;
process.exit(result.status ?? 1);

// Run shared prerequisites once, then exercise selected batches on the same build.
import { spawnSync } from "node:child_process";

const batches = {
  0: [],
  1: ["rome-kit"],
  2: ["identity", "identity --shell", "settings-dialog"],
  3: ["chat-geometry", "chat-workspace", "scroll", "composer", "composer-routing"],
  4: ["split-pane", "task-cards", "journey"],
  5: ["library-preview", "journey"],
  6: ["usage-period", "journey --brief"],
};
const args = process.argv.slice(2);
const selected = args.length ? args : Object.keys(batches);
if (selected.some(id => !Object.hasOwn(batches, id))) {
  throw Error("Expected migration batch numbers 0 through 6");
}
const tests = new Set(selected.flatMap(id => batches[id]));
if (tests.size && !process.env.B1_PLAYWRIGHT) throw Error("Set B1_PLAYWRIGHT to the Playwright module");
function run(command, ...argv) {
  console.log("+", command, ...argv);
  const result = spawnSync(command, argv, {stdio: "inherit"});
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}
run("bun", "run", "check:frontend");
if (selected.some(id => Number(id) >= 2)) {
  run("bun", "run", "build:workspace-preview");
  tests.add("matrix");
}
for (const test of tests) {
  const [name, ...flags] = test.split(" ");
  run(process.execPath, "frontend/assistant-web/tests/" + name + ".mjs", ...flags);
}
console.log("Migration code checks passed for batches", selected.join(", "));

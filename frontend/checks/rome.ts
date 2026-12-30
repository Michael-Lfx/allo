import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

function blob(bytes: Buffer) {
  return createHash("sha1").update("blob " + bytes.length + "\0").update(bytes).digest("hex");
}

// Frozen inventory from Rome 7a2e7456b0db3bb691dad5ac99b4a5d89ec5330b.
const inventory = readFileSync(join(import.meta.dir, "../ROME-SOURCE-FILES.tsv"));
if (blob(inventory) !== "16089be06099d41ad83ee7de6593635119469ed5") {
  throw Error("Rome inventory changed");
}
const root = join(import.meta.dir, "../rome");
const expected = new Map<string, string>();
for (const line of inventory.toString().trimEnd().split("\n").slice(1)) {
  const [, path, , hash] = line.split("\t");
  expected.set(path, hash);
}

function inspect(dir: string) {
  for (const entry of readdirSync(join(root, dir), { withFileTypes: true })) {
    const path = dir + entry.name;
    if (entry.isDirectory()) inspect(path + "/");
    else {
      if (!entry.isFile() || !expected.has(path)) throw Error("Unexpected Rome file " + path);
      if (blob(readFileSync(join(root, path))) !== expected.get(path)) {
        throw Error("Modified Rome file " + path);
      }
      expected.delete(path);
    }
  }
}

const count = expected.size;
inspect("");
if (expected.size) throw Error("Missing Rome file " + expected.keys().next().value);
console.log("Rome 7a2e7456b verified " + count + " source files");

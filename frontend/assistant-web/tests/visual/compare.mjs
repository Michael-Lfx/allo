// Offline only. Set NODE_PATH to an isolated node_modules with pngjs@7.0.0 (MIT).
// node compare.mjs rome.png flowy.png metadata.json <new-attempt-directory>
// Metadata supplies source SHAs, routes, environment, fixture and actions.
// Exit 1 means pixel differences. A match still requires independent review.
import {createRequire} from "node:module";
import {mkdirSync, readFileSync, writeFileSync} from "node:fs";
import {join} from "node:path";
import {pathToFileURL} from "node:url";
import {createHash} from "node:crypto";
const {PNG} = createRequire(import.meta.url)("pngjs");

export function compare(rome, flowy) {
  const {width, height} = rome;
  if (width !== flowy.width || height !== flowy.height) throw Error("PNG dimensions differ");
  const pair = new PNG({width: width * 2, height});
  const diff = new PNG({width, height});
  const stride = width * 4;
  const runs = []; // [y, first x, last x], inclusive
  let different = 0;
  for (let y = 0; y < height; y++) {
    const row = y * stride;
    rome.data.copy(pair.data, row * 2, row, row + stride);
    flowy.data.copy(pair.data, row * 2 + stride, row, row + stride);
    let start = -1;
    for (let x = 0; x < width; x++) {
      const offset = row + x * 4;
      if (rome.data.readUInt32BE(offset) !== flowy.data.readUInt32BE(offset)) {
        if (start < 0) start = x;
        different++;
        diff.data.writeUInt32BE(0xff00ffff, offset);
      } else {
        diff.data.writeUInt32BE(0x000000ff, offset);
        if (start >= 0) runs.push([y, start, x - 1]);
        start = -1;
      }
    }
    if (start >= 0) runs.push([y, start, width - 1]);
  }
  const total = width * height;
  return {pair, diff, stats: {width, height, total, different, ratio: different / total, runs}};
}

export function save(out, rome, flowy, metadata) {
  const decode = bytes => {
    const png = PNG.sync.read(bytes, {checkCRC: true});
    if (png.depth !== 8) throw Error("Expected 8-bit screenshot channels");
    return png;
  };
  const {pair, diff, stats} = compare(decode(rome), decode(flowy));
  const digest = bytes => createHash("sha256").update(bytes).digest("hex");
  const record = {...metadata, stats, sha256: {rome: digest(rome), flowy: digest(flowy)}, review: "pending"};
  mkdirSync(out); // Never reuse an earlier attempt, even after an interrupted write.
  const write = (name, bytes) => writeFileSync(join(out, name), bytes, {flag: "wx"});
  write("rome.png", rome);
  write("flowy.png", flowy);
  write("pair.png", PNG.sync.write(pair));
  write("diff.png", PNG.sync.write(diff));
  write("record.json", JSON.stringify(record) + "\n");
  return stats;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [rome, flowy, manifest, out] = process.argv.slice(2);
  const metadata = JSON.parse(readFileSync(manifest, "utf8"));
  const stats = save(out, readFileSync(rome), readFileSync(flowy), metadata);
  console.log(stats.different, "/", stats.total, "different pixels");
  if (stats.different) process.exitCode = 1;
}

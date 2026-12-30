import {test} from "node:test";
import assert from "node:assert/strict";
import {mkdtempSync, readFileSync, rmSync} from "node:fs";
import {join} from "node:path";
import {tmpdir} from "node:os";
import {createRequire} from "node:module";
import {compare, save} from "./compare.mjs";
const {PNG} = createRequire(import.meta.url)("pngjs");

function image(width = 2) {
  const picture = new PNG({width, height: 2});
  picture.data.fill(255);
  return picture;
}

test("one channel step at the final pixel is visible without alignment or tolerance", () => {
  const rome = image(), flowy = image();
  flowy.data[12]--;
  const {pair, diff, stats} = compare(rome, flowy);
  assert.deepEqual(stats, {width:2, height:2, total:4, different:1, ratio:0.25, runs:[[1,1,1]]});
  assert.equal(pair.width, 4);
  assert.equal(pair.data[28], 254);
  assert.deepEqual([...diff.data.slice(12)], [255,0,255,255]);
  assert.equal(compare(rome, rome).stats.different, 0);
  flowy.data[3]--;
  assert.equal(compare(rome, flowy).stats.different, 2);
  assert.throws(() => compare(rome, image(3)), /dimensions/);
});

test("stores untouched sources and derived evidence once, with no automatic sign-off", t => {
  const dir = mkdtempSync(join(tmpdir(), "rome-compare-"));
  t.after(() => rmSync(dir, {recursive:true, force:true}));
  const png = PNG.sync.write(image());
  const out = join(dir, "01");
  save(out, png, png, {state:"synthetic"});
  for (const file of ["rome","flowy"]) assert.deepEqual(readFileSync(join(out,file+".png")), png);
  for (const file of ["diff","pair"]) PNG.sync.read(readFileSync(join(out,file+".png")));
  const record = JSON.parse(readFileSync(join(out, "record.json")));
  assert.equal(record.state, "synthetic");
  assert.equal(record.review, "pending");
  assert.throws(() => save(out, png, png, {}), /EEXIST/);
});

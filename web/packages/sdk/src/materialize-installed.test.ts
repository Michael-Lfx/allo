import { mkdir, mkdtemp, readFile, rm, writeFile, link } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ResourceManifest } from "@flowy-agent-store/protocol";

import { materializeInstalled } from "./materialize-installed";

let temp: string;
let root: string;

beforeEach(async () => {
  temp = await mkdtemp(join(tmpdir(), "installed-materialize-"));
  root = join(temp, "snapshot");
  await mkdir(join(root, "skills", "demo", "scripts"), { recursive: true });
  await mkdir(join(root, "agents"), { recursive: true });
  await mkdir(join(root, "bin"), { recursive: true });
  await writeFile(join(root, "skills", "demo", "SKILL.md"), "---\nname: demo\n---\nbody");
  await writeFile(join(root, "skills", "demo", "scripts", "run.sh"), "echo hi");
  await writeFile(join(root, "agents", "lead.md"), "persona body");
  await writeFile(join(root, "bin", "init_task.py"), "print('hi')");
});

afterEach(async () => {
  await rm(temp, { recursive: true, force: true });
});

function manifest(overrides: Partial<ResourceManifest> = {}): ResourceManifest {
  return {
    snapshot_id: "snap-1",
    version: "1.0.0",
    pack_format: 4,
    root,
    content_digest: "sha256:demo",
    personas: [{ id: "wb-demo-lead", name: "Lead", path: "agents/lead.md" }],
    skills: [{ id: "wb-demo-demo", name: "demo", path: "skills/demo" }],
    assets: [{ path: "bin/init_task.py", kind: "script", size: 11, digest: "sha256:x" }],
    assets_truncated: false,
    connectors: [],
    ...overrides,
  };
}

async function supportsHardLinks(at: string): Promise<boolean> {
  const probe = join(at, "probe");
  const probeLink = join(at, "probe-link");
  await writeFile(probe, "x");
  try {
    await link(probe, probeLink);
    return true;
  } catch {
    return false;
  } finally {
    await rm(probe, { force: true });
    await rm(probeLink, { force: true });
  }
}

describe("materializeInstalled", () => {
  it("mirrors the installed snapshot with hard links and reports the counts", async () => {
    const target = join(temp, "out");
    const linked = await supportsHardLinks(temp);

    const result = await materializeInstalled(
      { store: { resources: async () => manifest() } },
      "snap-1",
      target,
    );

    expect(result.dir).toBe(target);
    expect(result.skills).toEqual(["demo"]);
    expect(result.personas).toEqual(["wb-demo-lead"]);
    expect(result.assets).toEqual(["bin/init_task.py"]);
    expect(await readFile(join(target, "skills", "demo", "SKILL.md"), "utf8")).toContain("body");
    expect(await readFile(join(target, "agents", "lead.md"), "utf8")).toBe("persona body");
    // A single persona also gets the export-shaped `persona.md`.
    expect(await readFile(join(target, "persona.md"), "utf8")).toBe("persona body");
    expect(JSON.parse(await readFile(join(target, "resource-manifest.json"), "utf8"))).toMatchObject(
      { snapshot_id: "snap-1" },
    );

    expect(result.linked + result.copied).toBe(5);
    if (linked) {
      expect(result.linked).toBeGreaterThan(0);
      expect(result.copied).toBe(0);
      // Same inode: writing through the target is visible in the snapshot.
      await writeFile(join(target, "skills", "demo", "SKILL.md"), "changed");
      expect(await readFile(join(root, "skills", "demo", "SKILL.md"), "utf8")).toBe("changed");
    }
  });

  it("copies when link mode is disabled and reports copied", async () => {
    const target = join(temp, "out-copy");
    const result = await materializeInstalled(
      { store: { resources: async () => manifest() } },
      "snap-1",
      target,
      { link: false },
    );

    expect(result.linked).toBe(0);
    expect(result.copied).toBe(5);
    await writeFile(join(target, "skills", "demo", "SKILL.md"), "changed");
    expect(await readFile(join(root, "skills", "demo", "SKILL.md"), "utf8")).toContain("body");
  });

  it("reports an asset inventory the host already truncated", async () => {
    const result = await materializeInstalled(
      { store: { resources: async () => manifest({ assets_truncated: true }) } },
      "snap-1",
      join(temp, "out-truncated"),
      { link: false },
    );
    expect(result.assets_truncated).toBe(true);
  });

  it("refuses a snapshot-relative path that escapes the root", async () => {
    await expect(
      materializeInstalled(
        {
          store: {
            resources: async () =>
              manifest({ skills: [{ id: "x", name: "x", path: "../outside" }] }),
          },
        },
        "snap-1",
        join(temp, "out-escape"),
      ),
    ).rejects.toThrow(/unsafe snapshot-relative path/);
  });

  it("refuses to write into the snapshot root itself", async () => {
    await expect(
      materializeInstalled({ store: { resources: async () => manifest() } }, "snap-1", root),
    ).rejects.toThrow(/snapshot root itself/);
  });
});

import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { APP_SERVER_PROTOCOL_VERSION } from "@flowy-agent-store/protocol";
import { launchHarness, type Harness } from "./index";

/**
 * End-to-end over the in-process host: a local `index` marketplace is added,
 * listed, one entry installed, and the installed snapshot re-read through the
 * SDK surface.
 *
 * No binary and no network: the fixture is written into a temp dir, so this runs
 * on every `vitest` invocation instead of behind an environment gate.
 */
let harness: Harness | null = null;
let workspace: string | null = null;

afterEach(async () => {
  await harness?.close();
  harness = null;
  if (workspace) await rm(workspace, { recursive: true, force: true });
  workspace = null;
});

describe("index market end-to-end (in-process host)", () => {
  it("adds a local index, lists it and installs one entry", async () => {
    workspace = await mkdtemp(join(tmpdir(), "sdk-index-e2e-"));
    const entriesDir = join(workspace, "entries", "demo-expert");
    await mkdir(join(entriesDir, "agents"), { recursive: true });
    await mkdir(join(entriesDir, "skills", "hello"), { recursive: true });
    await writeFile(
      join(entriesDir, "expert-pack.json"),
      JSON.stringify({ name: "demo-expert", version: "1.4.0", pack_format: 4, description: "demo" }),
    );
    await writeFile(join(entriesDir, "agents", "lead.md"), "# Lead\nYou lead.\n");
    await writeFile(join(entriesDir, "skills", "hello", "SKILL.md"), "---\nname: hello\n---\n");

    const indexFile = join(workspace, "index.json");
    await writeFile(
      indexFile,
      JSON.stringify({
        version: "1",
        entries: [{ name: "demo-expert", source: "entries/demo-expert", kind: "agent", version: "1.4.0" }],
      }),
    );

    harness = await launchHarness({
      client: { name: "sdk-index-e2e", version: "0.1.0" },
      requestTimeoutMs: 30_000,
    });
    expect(harness.handshake.protocol_version).toBe(APP_SERVER_PROTOCOL_VERSION);

    const market = await harness.addMarketplace({
      name: "local-e2e",
      source_kind: "index",
      source: indexFile,
    });
    expect(market.source_kind).toBe("index");
    expect(market.entry_count).toBe(1);

    const items = await harness.store.list();
    const target = items.find((item) => item.marketplace_id === market.marketplace_id);
    expect(target?.entry_name).toBe("demo-expert");
    expect(target?.available).toBe(true);

    const installed = await harness.store.install(target!);
    expect(installed.snapshotId).not.toBeNull();
    expect(installed.ok, installed.errors.join("; ")).toBe(true);
    expect(existsSync(harness.host.dataDir)).toBe(true);

    const after = await harness.store.list();
    const refreshed = after.find(
      (item) => item.marketplace_id === market.marketplace_id && item.entry_name === "demo-expert",
    );
    expect(refreshed?.installed).toBe(true);
  }, 60_000);
});

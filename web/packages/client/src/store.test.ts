/**
 * `StoreClient`: the lifecycle state machine over the flat protocol methods.
 *
 * `StoreClient` takes a structural `StoreHost`, so these tests drive a plain
 * fake — no transport, no WebSocket, no server. That is deliberate: everything
 * worth testing here is orchestration (what gets called, in what order, and what
 * the caller is told when it does not go to plan), not wire mapping.
 */
import { describe, expect, it } from "vitest";
import type {
  AgentDetail,
  ConnectorProbeResult,
  ConnectorStatusView,
  InstallOutcome,
  InstallStatus,
  ResourceManifest,
  SkillSummary,
  StoreInstallResult,
  StoreItem,
  StoreList,
  TeamDetail,
} from "@flowy-agent-store/protocol";
import { StoreClient, StoreError, type StoreHost } from "./store";

function item(overrides: Partial<StoreItem> = {}): StoreItem {
  return {
    id: "market-1/team-tools",
    marketplace_id: "market-1",
    marketplace_name: "Tools",
    entry_name: "team-tools",
    kind: "agent",
    name: "Team Tools",
    version: "2.0.0",
    source_kind: "directory",
    installed: false,
    update_available: false,
    snapshot_id: null,
    installed_version: null,
    blocked_reason: null,
    ...overrides,
  };
}

function outcome(overrides: Partial<InstallOutcome> = {}): InstallOutcome {
  return {
    component_id: "comp-1",
    kind: "agent",
    action: "created",
    ok: true,
    ...overrides,
  };
}

function installResult(overrides: Partial<StoreInstallResult> = {}): StoreInstallResult {
  return {
    marketplace_id: "market-1",
    entry_name: "team-tools",
    snapshot_id: "snap-1",
    version: "2.0.0",
    reused: false,
    installed_count: 1,
    warnings: [],
    errors: [],
    outcomes: [outcome()],
    ...overrides,
  };
}

function status(components: InstallStatus["components"], extra: Partial<InstallStatus> = {}): InstallStatus {
  return { snapshot_id: "snap-1", components, ...extra };
}

interface FakeOptions {
  store?: StoreItem[];
  /** Reported as `StoreList.markets_pending` (doc `49` TC-6). */
  marketsPending?: boolean;
  install?: StoreInstallResult;
  update?: StoreInstallResult;
  /** Successive `install/status` answers; the last one repeats. */
  statuses?: InstallStatus[];
  skills?: SkillSummary[];
  agent?: AgentDetail | null;
  team?: TeamDetail | null;
  probe?: ConnectorProbeResult[];
  connectorStatus?: ConnectorStatusView[];
  uninstall?: InstallStatus;
  disable?: InstallStatus;
  enable?: InstallStatus;
  resources?: ResourceManifest;
}

function fakeHost(options: FakeOptions = {}) {
  const calls: string[] = [];
  let statusIndex = 0;
  let probeIndex = 0;
  let connectorIndex = 0;
  const statuses = options.statuses ?? [status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" }])];

  const host: StoreHost = {
    async listStore(): Promise<StoreList> {
      calls.push("listStore");
      return { items: options.store ?? [], markets_pending: options.marketsPending };
    },
    async listStoreCategories() {
      calls.push("listStoreCategories");
      return { fetched_at: 0, marketplace_tags: [], items: [] };
    },
    async installStoreEntry(marketplaceId: string, entryName: string) {
      calls.push(`installStoreEntry:${marketplaceId}/${entryName}`);
      return options.install ?? installResult();
    },
    async updateStoreEntry(marketplaceId: string, entryName: string) {
      calls.push(`updateStoreEntry:${marketplaceId}/${entryName}`);
      return (
        options.update ??
        installResult({
          version: "2.0.0",
          previous_version: "1.0.0",
          previous_snapshot_id: "snap-1",
          released_count: 1,
          outcomes: [outcome({ action: "reused" })],
        })
      );
    },
    async getInstallStatus(snapshotId: string) {
      calls.push(`getInstallStatus:${snapshotId}`);
      const answer = statuses[Math.min(statusIndex, statuses.length - 1)];
      statusIndex += 1;
      return answer;
    },
    async uninstallInstall(snapshotId: string, componentIds: string[]) {
      calls.push(`uninstallInstall:${snapshotId}:${componentIds.join(",")}`);
      return (
        options.uninstall ??
        status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "not-installed" }], {
          outcomes: [outcome({ action: "removed" })],
        })
      );
    },
    async disableInstall(snapshotId: string, componentIds: string[]) {
      calls.push(`disableInstall:${snapshotId}:${componentIds.join(",")}`);
      return (
        options.disable ??
        status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "disabled" }], {
          outcomes: [outcome({ action: "disabled" })],
        })
      );
    },
    async enableInstall(snapshotId: string, componentIds: string[]) {
      calls.push(`enableInstall:${snapshotId}:${componentIds.join(",")}`);
      return options.enable ?? status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" }]);
    },
    async resources(snapshotId: string) {
      calls.push(`resources:${snapshotId}`);
      return (
        options.resources ?? {
          snapshot_id: snapshotId,
          version: "1.0.0",
          pack_format: 4,
          root: `C:\\data\\agent-store-imports\\${snapshotId}`,
          content_digest: "sha256:test",
          personas: [],
          skills: [],
          assets: [],
          assets_truncated: false,
          connectors: [],
        }
      );
    },
    skills: {
      async list() {
        calls.push("skills.list");
        return options.skills ?? [];
      },
    },
    agents: {
      async get(id: string) {
        calls.push(`agents.get:${id}`);
        if (options.agent === null) throw new Error("not found");
        return (
          options.agent ?? ({ id, name: "Team Tools", preset_id: "preset-1" } as unknown as AgentDetail)
        );
      },
    },
    teams: {
      async get(id: string) {
        calls.push(`teams.get:${id}`);
        if (options.team === null) throw new Error("not found");
        return options.team ?? ({ id, name: "Team Tools" } as unknown as TeamDetail);
      },
    },
    connectors: {
      async status(id: string) {
        calls.push(`connectors.status:${id}`);
        const list = options.connectorStatus ?? [{ connector_id: id, status: "connected" }];
        const answer = list[Math.min(connectorIndex, list.length - 1)];
        connectorIndex += 1;
        return answer;
      },
      async test(id: string) {
        calls.push(`connectors.test:${id}`);
        const list = options.probe ?? [{ connector_id: id, success: true, tools_truncated: false }];
        const answer = list[Math.min(probeIndex, list.length - 1)];
        probeIndex += 1;
        return answer;
      },
    },
  };
  return { host, calls };
}

describe("StoreClient · catalog reads", () => {
  const items = [
    item(),
    item({ entry_name: "notes", id: "market-1/notes", kind: "skill", name: "Release Notes", installed: true, snapshot_id: "snap-2", installed_version: "1.0.0", update_available: true }),
    item({ entry_name: "mail", id: "market-1/mail", kind: "connector", name: "Mail", installed: true, snapshot_id: "snap-3" }),
  ];

  it("search matches the fields a user can see, case-insensitively", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    expect((await client.search("release")).map((entry) => entry.entry_name)).toEqual(["notes"]);
    expect((await client.search("TEAM")).map((entry) => entry.entry_name)).toEqual(["team-tools"]);
    expect(await client.search("")).toHaveLength(3);
  });

  it("search can narrow by kind", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    expect((await client.search("", { kind: "skill" })).map((entry) => entry.entry_name)).toEqual(["notes"]);
  });

  /**
   * Doc 43: the host joins the dictionary, so a resolved category's name is
   * searchable text; the raw `category_id` rides along untouched either way.
   */
  it("search reaches the joined category name, and categories() passes through", async () => {
    const withCategory = item({
      entry_name: "analyst",
      id: "experts/analyst",
      category_id: "04-DataAI",
      category: { id: "04-DataAI", name: { zh: "数据智能", en: "Data & AI" } },
    });
    const { host } = fakeHost({ store: [withCategory] });
    const client = new StoreClient(host);

    expect((await client.search("数据智能")).map((entry) => entry.entry_name)).toEqual(["analyst"]);

    const dictionary = await client.categories();
    expect(dictionary.items).toEqual([]);
  });

  it("installed() returns only installed items", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    expect((await client.installed()).map((entry) => entry.entry_name)).toEqual(["notes", "mail"]);
  });

  /**
   * The catalogue name and the runtime name are two different things, and only
   * the second one is what every other surface hands a caller. Real pair: the
   * entry `fenbi-baokao-decision` installs a server called `fenbi_mcp`.
   */
  describe("findByConnector", () => {
    const connectorItem = item({
      id: "builtin/fenbi-baokao-decision",
      entry_name: "fenbi-baokao-decision",
      kind: "connector",
      name: "粉笔",
      installed: true,
      snapshot_id: "snap-fenbi",
    });
    const noteItem = item({
      id: "market-1/notes",
      entry_name: "notes",
      kind: "skill",
      name: "Release Notes",
      installed: true,
      snapshot_id: "snap-notes",
    });
    const components = [
      status([{ id: "comp-fenbi", kind: "connector", name: "fenbi_mcp", state: "disabled" }]),
      status([{ id: "comp-notes", kind: "skill", name: "notes", state: "installed" }]),
    ];

    it("finds the owning item from the name the runtime and tool namespace use", async () => {
      const { host } = fakeHost({ store: [connectorItem, noteItem], statuses: components });
      const client = new StoreClient(host);

      // The premise: the catalogue cannot answer this by text, because the
      // connector's runtime name is in none of its fields.
      expect(await client.search("fenbi_mcp")).toEqual([]);

      const found = await client.findByConnector("fenbi_mcp");
      expect(found?.entry_name).toBe("fenbi-baokao-decision");
      // The item is the one `setEnabled` needs, snapshot and all.
      expect(found?.snapshot_id).toBe("snap-fenbi");
    });

    it("also accepts the connector id, and never matches a non-connector component", async () => {
      const { host } = fakeHost({ store: [connectorItem, noteItem], statuses: components });
      const client = new StoreClient(host);
      expect((await client.findByConnector("comp-fenbi"))?.entry_name).toBe("fenbi-baokao-decision");

      // A skill component with the same name must not be mistaken for it.
      const { host: skillHost } = fakeHost({
        store: [noteItem],
        statuses: [status([{ id: "comp-fenbi", kind: "skill", name: "fenbi_mcp", state: "installed" }])],
      });
      expect(await new StoreClient(skillHost).findByConnector("fenbi_mcp")).toBeNull();
    });

    it("returns null rather than guessing, and asks nothing for an empty id", async () => {
      const { host, calls } = fakeHost({
        store: [noteItem],
        statuses: [status([{ id: "comp-notes", kind: "skill", name: "notes", state: "installed" }])],
      });
      const client = new StoreClient(host);
      expect(await client.findByConnector("fenbi_mcp")).toBeNull();

      calls.length = 0;
      expect(await client.findByConnector("  ")).toBeNull();
      expect(calls).toEqual([]);
    });
  });

  describe("dependencies", () => {
    const connector = item({
      id: "connectors/adc-sandbox",
      marketplace_id: "connectors",
      entry_name: "adc-sandbox",
      kind: "connector",
      name: "ADC 专区",
      installed: false,
    });
    const bundled = item({
      id: "skills/adc-sandbox-usage",
      marketplace_id: "skills",
      entry_name: "adc-sandbox-usage",
      kind: "skill",
      name: "adc-sandbox-usage",
      required_connectors: ["adc-sandbox"],
      blocked_reason: 'requires connector adc-sandbox; install it from the connectors market',
    });

    it("resolves a declared entry name across markets", async () => {
      const { host } = fakeHost({ store: [bundled, connector], marketsPending: false });
      const client = new StoreClient(host);
      const found = await client.dependencies(bundled);
      expect(found.map((entry) => entry.entry_name)).toEqual(["adc-sandbox"]);
    });

    it("skips declarations the catalogue cannot resolve instead of throwing", async () => {
      const orphan = item({ ...bundled, required_connectors: ["gone-connector"] });
      const { host } = fakeHost({ store: [orphan, connector] });
      expect(await new StoreClient(host).dependencies(orphan)).toEqual([]);
    });

    it("asks nothing for an item without declarations", async () => {
      const { host, calls } = fakeHost({ store: [connector] });
      const client = new StoreClient(host);
      expect(await client.dependencies(item())).toEqual([]);
      expect(calls).toEqual([]);
    });

    it("reuses a caller-provided catalogue instead of issuing a second list", async () => {
      const { host, calls } = fakeHost({ store: [bundled, connector] });
      const client = new StoreClient(host);
      const catalogue = await client.list();
      calls.length = 0;
      await client.dependencies(bundled, catalogue);
      expect(calls).toEqual([]);
    });
  });

  it("checkUpdates() requires installed AND update_available", async () => {
    const { host } = fakeHost({
      store: [
        item({ update_available: true }),
        ...items,
      ],
    });
    const client = new StoreClient(host);

    // The first item has a pending update but was never installed; reporting it
    // would offer an "update" for something the user never had.
    expect((await client.checkUpdates()).map((entry) => entry.entry_name)).toEqual(["notes"]);
  });

  it("updateHint never invents an update path", () => {
    const { host } = fakeHost();
    const client = new StoreClient(host);

    expect(client.updateHint(item())).toBe("none");
    expect(client.updateHint(item({ installed: true }))).toBe("none");
    expect(
      client.updateHint(item({ installed: true, update_available: true, snapshot_id: "snap-1" })),
    ).toBe("update");
    expect(client.updateHint(item({ installed: true, update_available: true, snapshot_id: null }))).toBe(
      "unknown",
    );
  });
});

describe("StoreClient · install", () => {
  it("installs and reports the server's per-component detail", async () => {
    const { host, calls } = fakeHost({
      install: installResult({ outcomes: [outcome({ action: "reused" })] }),
    });
    const client = new StoreClient(host);

    const result = await client.install(item(), { waitForReady: false });

    expect(calls).toContain("installStoreEntry:market-1/team-tools");
    expect(result).toMatchObject({ snapshotId: "snap-1", reused: false, ok: true });
    expect(result.components).toEqual([outcome({ action: "reused" })]);
  });

  it("reports a failed component as not ok", async () => {
    const { host } = fakeHost({
      install: installResult({
        errors: ["comp-1: preset_create_failed"],
        outcomes: [outcome({ action: "failed", ok: false, code: "preset_create_failed" })],
      }),
    });
    const client = new StoreClient(host);

    const result = await client.install(item(), { waitForReady: false });

    expect(result.ok).toBe(false);
    expect(result.components[0].code).toBe("preset_create_failed");
  });

  it("refuses a blocked entry before spending a round trip", async () => {
    const { host, calls } = fakeHost();
    const client = new StoreClient(host);

    await expect(client.install(item({ blocked_reason: "strict entry without plugin.json" }))).rejects.toThrow(
      StoreError,
    );
    expect(calls).toEqual([]);
  });

  it("does not treat a missing `outcomes` array as an empty install", async () => {
    const { host } = fakeHost({ install: installResult({ outcomes: undefined }) });
    const client = new StoreClient(host);

    const result = await client.install(item(), { waitForReady: false });

    // No detail is not the same as no work: the aggregate counts still say the
    // install happened.
    expect(result.ok).toBe(true);
    expect(result.components).toEqual([]);
  });
  it("passes the host's resource manifest through an install", async () => {
    const resources: ResourceManifest = {
      snapshot_id: "snap-1",
      version: "2.0.0",
      pack_format: 4,
      root: "C:\\data\\agent-store-imports\\snap-1",
      content_digest: "sha256:abc",
      personas: [],
      skills: [{ id: "wb-x-demo", name: "demo", path: "skills/demo" }],
      assets: [],
      assets_truncated: false,
      connectors: [],
    };
    const { host } = fakeHost({ install: installResult({ resources }) });
    const client = new StoreClient(host);

    const outcome = await client.install(item(), { waitForReady: false });
    expect(outcome.resources).toEqual(resources);
  });
});

describe("StoreClient · update", () => {
  const upgradable = item({
    installed: true,
    snapshot_id: "snap-1",
    installed_version: "1.0.0",
    update_available: true,
  });

  it("upgrades through the dedicated verb and reports the version pair", async () => {
    const { host, calls } = fakeHost();
    const client = new StoreClient(host);

    const result = await client.update(upgradable, { waitForReady: false });

    expect(calls).toContain("updateStoreEntry:market-1/team-tools");
    expect(calls).not.toContain("installStoreEntry:market-1/team-tools");
    expect(result).toMatchObject({
      snapshotId: "snap-1",
      ok: true,
      fromVersion: "1.0.0",
      toVersion: "2.0.0",
      releasedCount: 1,
    });
  });

  it("carries the host's `released_count: 0` through as 'nothing was released'", async () => {
    // The failure case the whole ordering exists for: the new version did not
    // land, so the previous installation was left alone.
    const { host } = fakeHost({
      update: installResult({
        version: "1.0.0",
        previous_version: "1.0.0",
        previous_snapshot_id: "snap-1",
        released_count: 0,
        errors: ["comp-1: preset_update_failed"],
        outcomes: [outcome({ action: "failed", ok: false, code: "preset_update_failed" })],
      }),
    });
    const client = new StoreClient(host);

    const result = await client.update(upgradable, { waitForReady: false });

    expect(result.ok).toBe(false);
    expect(result.releasedCount).toBe(0);
    // The reason has to survive to the caller: `ok: false` with nothing to show
    // is exactly the un-explainable failure (`18` §11 D10).
    expect(result.errors).toEqual(["comp-1: preset_update_failed"]);
  });

  it("treats a no-op update as ok, not as a failure", async () => {
    const { host } = fakeHost({
      update: installResult({ reused: true, installed_count: 0, outcomes: [] }),
    });
    const client = new StoreClient(host);

    const result = await client.update(upgradable, { waitForReady: false });

    expect(result.ok).toBe(true);
    expect(result.reused).toBe(true);
    expect(result.components).toEqual([]);
  });

  it("refuses an item with no snapshot instead of guessing", async () => {
    const { host, calls } = fakeHost();
    const client = new StoreClient(host);

    await expect(
      client.update(item({ installed: true, update_available: true, snapshot_id: null })),
    ).rejects.toThrow(StoreError);
    expect(calls).toEqual([]);
  });
});

describe("StoreClient · waitForReady", () => {
  it("times out while the agent has no preset yet", async () => {
    const { host, calls } = fakeHost({
      statuses: [
        status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" }]),
        status([{ id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" }]),
      ],
      agent: { id: "comp-1", name: "Team Tools" } as unknown as AgentDetail, // no preset_id yet
    });
    const client = new StoreClient(host, { readyPollMs: 1, readyTimeoutMs: 40 });

    const result = await client.install(item());

    expect(result.ready).toBe(false);
    expect(result.readyIssue).toBe("ready_timeout");
    expect(calls.filter((call) => call === "agents.get:comp-1").length).toBeGreaterThan(1);
  });

  it("resolves ready once the host reports the component usable", async () => {
    const { host } = fakeHost({
      agent: { id: "comp-1", name: "Team Tools", preset_id: "preset-1" } as unknown as AgentDetail,
    });
    const client = new StoreClient(host, { readyPollMs: 1, readyTimeoutMs: 50 });

    const result = await client.install(item());

    expect(result.ready).toBe(true);
    expect(result.snapshotId).toBe("snap-1");
  });

  it("keeps the install when readiness times out", async () => {
    const { host } = fakeHost({
      statuses: [status([{ id: "comp-1", kind: "skill", name: "Nowhere", state: "installed" }])],
      skills: [],
    });
    const client = new StoreClient(host, { readyPollMs: 1, readyTimeoutMs: 15 });

    const result = await client.install(item());

    // A slow component must never be reported as a failed install.
    expect(result.snapshotId).toBe("snap-1");
    expect(result.ready).toBe(false);
    expect(result.readyIssue).toBe("ready_timeout");
    expect(result.readyComponentId).toBe("comp-1");
  });

  it("returns immediately when a connector needs authorization", async () => {
    const { host, calls } = fakeHost({
      statuses: [status([{ id: "conn-1", kind: "connector", name: "Mail", state: "installed" }])],
      probe: [{ connector_id: "conn-1", success: false, code: "authorization_required", tools_truncated: false }],
      connectorStatus: [{ connector_id: "conn-1", status: "authorization_required" }],
    });
    const client = new StoreClient(host, { readyPollMs: 1, readyTimeoutMs: 2_000 });

    const result = await client.install(item());

    expect(result.ready).toBe(false);
    expect(result.readyIssue).toBe("authorization_required");
    // Polling could never fix it, so it must not have burned the timeout.
    expect(calls.filter((call) => call.startsWith("connectors.test")).length).toBe(1);
  });

  it("enables a connector before probing it", async () => {
    const { host, calls } = fakeHost({
      statuses: [status([{ id: "conn-1", kind: "connector", name: "Mail", state: "installed" }])],
      probe: [{ connector_id: "conn-1", success: true, tools_truncated: false }],
    });
    const client = new StoreClient(host, { readyPollMs: 1, readyTimeoutMs: 50 });

    const result = await client.install(item());

    // A freshly registered connector is disabled by design, so probing first
    // would always fail; the enable must come first.
    expect(result.ready).toBe(true);
    expect(calls.indexOf("enableInstall:snap-1:conn-1")).toBeLessThan(
      calls.indexOf("connectors.test:conn-1"),
    );
  });

  it("probes a connector on a slower cadence than it reads its status", async () => {
    const { host, calls } = fakeHost({
      statuses: [status([{ id: "conn-1", kind: "connector", name: "Mail", state: "installed" }])],
      // Never succeeds and never says "authorization required": the only shape
      // that keeps the readiness loop going.
      probe: [{ connector_id: "conn-1", success: false, tools_truncated: false }],
      connectorStatus: [{ connector_id: "conn-1", status: "error" }],
    });
    const client = new StoreClient(host, {
      readyPollMs: 1,
      readyPollMaxMs: 4,
      readyProbeMs: 60,
      readyTimeoutMs: 220,
    });

    const result = await client.install(item());

    expect(result.ready).toBe(false);
    expect(result.readyIssue).toBe("ready_timeout");

    const probes = calls.filter((call) => call.startsWith("connectors.test")).length;
    const statusReads = calls.filter((call) => call.startsWith("connectors.status")).length;
    // A probe connects for real and reads the connector's token (with a refresh
    // when it is near expiry, and another on a 401); the status read is a local
    // projection. The poll must therefore be dominated by the cheap read.
    expect(statusReads).toBeGreaterThan(probes);
    // ~220ms budget at a 60ms probe cadence: the first round plus at most three.
    expect(probes).toBeLessThanOrEqual(4);
  });

  it("honours an abort signal", async () => {
    const { host } = fakeHost({
      statuses: [status([{ id: "comp-1", kind: "skill", name: "Nowhere", state: "installed" }])],
      skills: [],
    });
    const controller = new AbortController();
    const client = new StoreClient(host, { readyPollMs: 50, readyTimeoutMs: 5_000 });

    const pending = client.install(item(), { signal: controller.signal });
    controller.abort();

    await expect(pending).rejects.toMatchObject({ code: "aborted" });
  });
});

describe("StoreClient · uninstall and setEnabled", () => {
  it("uninstalls every installed component of the item's snapshot", async () => {
    const { host, calls } = fakeHost({
      statuses: [
        status([
          { id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" },
          { id: "comp-2", kind: "skill", name: "Notes", state: "not-installed" },
        ]),
      ],
    });
    const client = new StoreClient(host);

    const result = await client.uninstall(item({ installed: true, snapshot_id: "snap-1" }));

    // Only the installed component is named; the not-installed one has nothing
    // to release and the server refuses an empty list.
    expect(calls).toContain("uninstallInstall:snap-1:comp-1");
    expect(result.ok).toBe(true);
    expect(result.components[0].action).toBe("removed");
  });

  it("treats an already-released component as success", async () => {
    const { host } = fakeHost({
      statuses: [
        status([
          { id: "comp-1", kind: "agent", name: "Team Tools", state: "installed" },
          { id: "comp-2", kind: "skill", name: "Notes", state: "not-installed" },
        ]),
      ],
      uninstall: status([], {
        outcomes: [
          outcome({
            component_id: "comp-2",
            action: "skipped",
            ok: false,
            code: "component_not_installed",
          }),
        ],
        errors: ["comp-2: component_not_installed"],
      }),
    });
    const client = new StoreClient(host);

    const result = await client.uninstall(item({ installed: true, snapshot_id: "snap-1" }));

    // The server names it; the client must not swallow the code, and must not
    // pretend the whole operation failed either.
    expect(result.components[0].code).toBe("component_not_installed");
    expect(result.ok).toBe(false);
  });

  it("refuses to uninstall an item with no snapshot", async () => {
    const { host } = fakeHost();
    const client = new StoreClient(host);

    await expect(client.uninstall(item())).rejects.toMatchObject({ code: "not_installed" });
  });

  it("passes a skill's flag-only marker through instead of hiding it", async () => {
    const { host, calls } = fakeHost({
      statuses: [status([{ id: "comp-2", kind: "skill", name: "Notes", state: "installed" }])],
      disable: status([{ id: "comp-2", kind: "skill", name: "Notes", state: "disabled" }], {
        outcomes: [
          outcome({
            component_id: "comp-2",
            kind: "skill",
            action: "marked",
            ok: true,
            code: "skill_disable_flag_only",
          }),
        ],
      }),
    });
    const client = new StoreClient(host);

    const result = await client.setEnabled(item({ installed: true, snapshot_id: "snap-1" }), false);

    expect(calls).toContain("disableInstall:snap-1:comp-2");
    expect(result.components[0].code).toBe("skill_disable_flag_only");
    expect(result.ok).toBe(true);
  });

  it("setEnabled(true) enables the named components", async () => {
    const { host, calls } = fakeHost({
      statuses: [status([{ id: "conn-1", kind: "connector", name: "Mail", state: "installed" }])],
    });
    const client = new StoreClient(host);

    await client.setEnabled(item({ installed: true, snapshot_id: "snap-1" }), true);

    expect(calls).toContain("enableInstall:snap-1:conn-1");
  });
});

/**
 * Doc `49` §3.2 / §3.4 / §3.6: what the catalogue search promises on top of the
 * substring scan it replaced.
 */
describe("StoreClient · search semantics", () => {
  const items = [
    item({ entry_name: "baidu-netdisk", id: "connectors/baidu-netdisk", kind: "connector", name: "百度网盘" }),
    item({ entry_name: "notes", id: "market-1/notes", kind: "skill", name: "Release Notes", installed: true }),
    item({
      entry_name: "archiver",
      id: "market-1/archiver",
      kind: "connector",
      name: "Archiver",
      description: "将网盘里的文件打包下载",
    }),
  ];

  it("matches every term, even when they sit in different parts of the name (TC-1)", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    // Both terms live inside one name, but not contiguously: the old whole-string
    // scan returned zero rows for this query.
    expect((await client.search("百度 网盘")).map((entry) => entry.entry_name)).toEqual(["baidu-netdisk"]);
  });

  it("still requires all terms (no silent OR)", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    expect(await client.search("百度 不存在")).toEqual([]);
  });

  it("treats an empty query as no text filter, with and without a kind (TC-4)", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    expect(await client.search("   ")).toHaveLength(3);
    expect((await client.search("", { kind: "skill" })).map((entry) => entry.entry_name)).toEqual(["notes"]);
    // `""` is falsy, so it must behave as "no kind filter" rather than "no rows".
    expect(await client.search("", { kind: "" as never })).toHaveLength(3);
  });

  it("narrows to installed entries in a single catalogue read (TC-5)", async () => {
    const { host, calls } = fakeHost({ store: items });
    const client = new StoreClient(host);

    const hits = await client.searchInstalled("");

    expect(hits.map((entry) => entry.entry_name)).toEqual(["notes"]);
    expect(calls.filter((call) => call === "listStore")).toHaveLength(1);
  });

  it("reports an incomplete catalogue instead of letting a search lie (TC-6)", async () => {
    const { host } = fakeHost({ store: items, marketsPending: true });
    const client = new StoreClient(host);

    const status = await client.listStatus();

    expect(status.marketsPending).toBe(true);
    expect(status.items).toHaveLength(3);
  });

  it("issues no request when the caller pre-fetched the catalogue (TC-7)", async () => {
    const { host, calls } = fakeHost({ store: items });
    const client = new StoreClient(host);

    const { items: prefetched } = await client.listStatus();
    calls.length = 0;

    const matches = await client.searchWithHits("网盘", { items: prefetched });

    expect(matches.map((match) => match.item.entry_name)).toEqual(["baidu-netdisk", "archiver"]);
    expect(calls).toEqual([]);
  });

  it("orders name hits before description-only hits (TC-12)", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    // `baidu-netdisk` matches on its name, `archiver` only on its description,
    // and the catalogue order happens to be the other way round.
    expect((await client.search("网盘")).map((entry) => entry.entry_name)).toEqual(["baidu-netdisk", "archiver"]);
  });

  it("hands highlight ranges to the caller, on the rendered field (TC-8)", async () => {
    const { host } = fakeHost({ store: items });
    const client = new StoreClient(host);

    const [match] = await client.searchWithHits("网盘");

    expect(match.hits).toContainEqual({ field: "name", ranges: [[2, 4]] });
    expect(match.offLanguage).toBe(false);
  });
});

describe("StoreClient.avatarUrl", () => {
  it("prefers the absolute index icon and resolves relative routes against the host base", () => {
    const { host } = fakeHost();
    const client = new StoreClient(host);
    expect(
      client.avatarUrl({ icon_url: "https://cdn.example/icons/a.webp", avatar_url: null }),
    ).toBe("https://cdn.example/icons/a.webp");

    const relative = "/api/app-server/store/m/entries/e/assets/icons/a.webp";
    expect(client.avatarUrl({ icon_url: null, avatar_url: relative })).toBeNull();

    const withBase = new StoreClient({ ...host, baseUrl: "http://127.0.0.1:54211/" });
    expect(withBase.avatarUrl({ icon_url: null, avatar_url: relative })).toBe(
      `http://127.0.0.1:54211${relative}`,
    );
    expect(withBase.avatarUrl({ icon_url: null, avatar_url: null })).toBeNull();
  });
});

describe("StoreClient · resource manifest", () => {
  it("returns the installed snapshot's local view unchanged", async () => {
    const manifest: ResourceManifest = {
      snapshot_id: "snap-9",
      version: "1.2.0",
      pack_format: 4,
      root: "C:\\data\\agent-store-imports\\snap-9",
      content_digest: "sha256:abc",
      personas: [{ id: "wb-x-lead", name: "Lead", path: "agents/lead.md" }],
      skills: [{ id: "wb-x-demo", name: "demo", path: "skills/demo" }],
      assets: [],
      assets_truncated: false,
      connectors: [
        { id: "wb-x-gh", name: "github", mcp_server_id: "srv-1", enabled: true },
      ],
    };
    const { host, calls } = fakeHost({ resources: manifest });
    const client = new StoreClient(host);

    await expect(client.resources("snap-9")).resolves.toEqual(manifest);
    expect(calls).toContain("resources:snap-9");
  });
});

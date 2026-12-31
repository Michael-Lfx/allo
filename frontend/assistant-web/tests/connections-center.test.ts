import { describe, expect, test } from "bun:test";
import {
  accountTitle,
  disconnectAccount,
  hostOfAddress,
  isAddress,
  isInternalHref,
  isTerminalSetup,
  offlineAccountCodeRequest,
  resolveRoute,
  spacesOf,
  startSetup,
  toInternalPath,
  type ApiConnection,
  type Kind,
} from "../src/connections/lib/connections-offline";

describe("C6c connections center and setup offline helpers", () => {
  test("address parsing, internal href checks, and route resolution stay pure", () => {
    expect(isAddress("https://mcp.example.com/mcp")).toBe(true);
    expect(isAddress("mcp.example.com")).toBe(true);
    expect(isAddress("github")).toBe(false);
    expect(hostOfAddress("mcp.example.com/secret")).toBe("mcp.example.com");
    expect(isInternalHref("/settings/connections")).toBe(true);
    expect(toInternalPath("/settings/connections")).toBe("/settings/connections");
    const kind: Kind = {
      kind: "github",
      name: "GitHub",
      icon: { url: null },
      origin: "rome",
      status: null,
      connect: null,
      accounts: [{ id: "acc-1", name: "Alice", handle: "@alice", status: { state: "working" } }],
    };
    expect(accountTitle(kind, kind.accounts[0])).toBe("Alice");
    expect(resolveRoute([kind], [], "github")?.kind.kind).toBe("github");
  });

  test("offline setup, disconnect, account code, and spaces fail closed", async () => {
    expect(isTerminalSetup({ status: "done", grant: {} })).toBe(true);
    expect(isTerminalSetup({ status: "cancelled" })).toBe(true);
    expect((await startSetup("github", "oauth")).ok).toBe(false);
    expect((await disconnectAccount("acc-1")).ok).toBe(false);
    expect((await offlineAccountCodeRequest()).status).toBe(501);
    const conn = { id: "acc-1", account: { platform: "discord", id: "acc-1" } } as ApiConnection;
    expect(spacesOf({ spaces: [], complete: true }, conn)).toEqual({ whole: null, places: [], partial: false });
  });
});

import { describe, expect, test } from "bun:test";
import {
  appKeyNameError,
  parseAppKeysEnv,
  parseListingId,
  parseRemixIntent,
  parseRemixSearch,
  offlineStoreRequest,
  saveAppKey,
  saveVaultSecret,
  VaultError,
} from "../src/apps/lib/apps-offline";
import { ApiError } from "../src/lib/fetch-json";

describe("C6b apps center pure helpers and offline fail-closed adapters", () => {
  test("listing id and remix search parsing enforce exact grammar", () => {
    expect(parseListingId("@alice/notes")).toEqual({ scoped: true, handle: "alice", slug: "notes", id: "@alice/notes" });
    expect(parseListingId("@alice/alice")).toBeNull();
    expect(parseListingId("morning-brief")).toEqual({ scoped: false, handle: "morning-brief", slug: "", id: "morning-brief" });
    expect(parseRemixIntent({ listingId: "morning-brief", version: "1.2.3" })).toEqual({
      listingId: "morning-brief",
      version: "1.2.3",
    });
    expect(parseRemixSearch(new URLSearchParams("listingId=morning-brief&version=1.2.3"))).toEqual({
      listingId: "morning-brief",
      version: "1.2.3",
    });
  });

  test("app keys env parser and name validator handle quotes and duplicates", () => {
    expect(appKeyNameError("MY_KEY")).toBeNull();
    expect(appKeyNameError("bad-key")).not.toBeNull();
    const ok = parseAppKeysEnv('FOO="bar\\nbaz"\nBAR=123 # comment');
    expect(ok.entries?.map((e) => [e.name, e.value])).toEqual([
      ["FOO", "bar\nbaz"],
      ["BAR", "123"],
    ]);
    const dup = parseAppKeysEnv("FOO=1\nFOO=2");
    expect(dup.error?.reason).toBe("duplicate");
  });

  test("offline store, app keys, and vault mutations fail closed", async () => {
    const res = await offlineStoreRequest("/api/apps");
    expect(res.ok).toBe(false);
    expect(res.status).toBe(501);
    await expect(saveAppKey({ name: "FOO", value: "bar" })).rejects.toBeInstanceOf(ApiError);
    await expect(saveVaultSecret({ name: "FOO", value: "bar" })).rejects.toBeInstanceOf(VaultError);
  });
});

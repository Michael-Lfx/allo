/**
 * Release gate: prove the *about-to-be-published* artifacts work before
 * publishing. Invoked by `publish-packages.ts` with no arguments:
 *
 *   1. start the SDK's in-process host via `launchHarness` against a fresh temp
 *      data dir (no binary, no child process),
 *   2. run a protocol roundtrip (`initialize` → `store/list`) through the public
 *      client surface,
 *   3. assert the handshake fingerprint.
 *
 * Also runnable standalone:
 *   bun scripts/verify-published-sdk.ts
 */
import { APP_SERVER_PROTOCOL_VERSION } from "@flowy-agent-store/protocol";
import { launchHarness } from "@flowy-agent-store/sdk";

const VERSION = "0.1.0-beta.1";

const harness = await launchHarness({
  requestTimeoutMs: 120_000,
  client: { name: "verify-published-sdk", version: VERSION },
});
try {
  const handshake = harness.handshake;
  if (handshake.protocol_version !== APP_SERVER_PROTOCOL_VERSION) {
    throw new Error(
      `fingerprint mismatch: host ${handshake.protocol_version}, SDK ${APP_SERVER_PROTOCOL_VERSION}`,
    );
  }
  const store = await harness.store.list();
  console.log(
    "VERIFY-OK",
    JSON.stringify({
      dataDir: harness.host.dataDir,
      transport: harness.host.transport,
      protocolVersion: handshake.protocol_version,
      storeItems: store.length,
    }),
  );
} finally {
  await harness.close();
}

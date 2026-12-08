import { describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import {
  curlDownloadArgs,
  downloadWithFetch,
  isTransientDownloadError,
  normalizeArch,
  normalizePlatform,
  platformAsset,
  releaseDownloadHeaders,
  resolveRgTarget,
} from "./ensure-bundled-rg.mjs";

const CLOSED_SOCKET = new Error(
  "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()",
);

function textBody(text) {
  return Readable.toWeb(Readable.from([Buffer.from(text)]));
}

describe("resolveRgTarget", () => {
  test("uses TAURI_ENV_* for cross-compile on arm host", () => {
    const target = resolveRgTarget(
      {
        TAURI_ENV_TARGET_TRIPLE: "x86_64-apple-darwin",
        TAURI_ENV_ARCH: "x86_64",
        TAURI_ENV_PLATFORM: "darwin",
      },
      { platform: "darwin", arch: "arm64" },
    );
    expect(target).toEqual({
      platform: "darwin",
      arch: "x64",
      triple: "x86_64-apple-darwin",
      binary: "rg",
    });
    expect(platformAsset(target.platform, target.arch).url).toContain("x86_64-apple-darwin");
  });

  test("falls back to host when Tauri env is absent", () => {
    const target = resolveRgTarget({}, { platform: "darwin", arch: "arm64" });
    expect(target.platform).toBe("darwin");
    expect(target.arch).toBe("arm64");
    expect(target.triple).toBe("aarch64-apple-darwin");
  });

  test("universal-apple-darwin requests a fat binary", () => {
    const target = resolveRgTarget(
      { TAURI_ENV_TARGET_TRIPLE: "universal-apple-darwin" },
      { platform: "darwin", arch: "arm64" },
    );
    expect(target.arch).toBe("universal");
    expect(target.triple).toBe("universal-apple-darwin");
  });
});

describe("normalize helpers", () => {
  test("normalizeArch maps cargo names", () => {
    expect(normalizeArch("x86_64")).toBe("x64");
    expect(normalizeArch("aarch64")).toBe("arm64");
  });

  test("normalizePlatform maps tauri names", () => {
    expect(normalizePlatform("windows")).toBe("win32");
    expect(normalizePlatform("darwin")).toBe("darwin");
  });
});

describe("ripgrep download", () => {
  test("does not forward the Actions token to the public release CDN", () => {
    const previous = process.env.GITHUB_TOKEN;
    process.env.GITHUB_TOKEN = "ghs_test_token";
    try {
      const headers = releaseDownloadHeaders();
      expect(headers).toEqual({ "User-Agent": "allo/ensure-bundled-rg" });
      expect(headers.Authorization).toBeUndefined();
      const args = curlDownloadArgs("https://github.com/BurntSushi/ripgrep/releases/download/rg.tar.gz", "rg.tar.gz");
      expect(args).toContain("--retry-all-errors");
      expect(args).toContain("--location");
      expect(args.join("\n")).not.toContain("ghs_test_token");
      expect(args.join("\n")).not.toContain("Authorization");
    } finally {
      if (previous === undefined) delete process.env.GITHUB_TOKEN;
      else process.env.GITHUB_TOKEN = previous;
    }
  });

  test("treats bun's closed socket as retryable and a 404 as final", () => {
    expect(isTransientDownloadError(CLOSED_SOCKET)).toBe(true);
    expect(isTransientDownloadError(new Error("download failed HTTP 503 for https://example.test/rg"))).toBe(true);
    expect(isTransientDownloadError(new Error("download failed HTTP 404 for https://example.test/rg"))).toBe(false);
  });

  test("retries a closed socket and then writes the archive", async () => {
    const dir = mkdtempSync(join(tmpdir(), "ensure-rg-"));
    const dest = join(dir, "rg.tar.gz");
    let calls = 0;
    try {
      await downloadWithFetch("https://example.test/rg.tar.gz", dest, {
        attempts: 3,
        sleep: async () => {},
        fetchImpl: async (_url, init) => {
          calls += 1;
          expect(init.headers.Authorization).toBeUndefined();
          if (calls < 3) throw CLOSED_SOCKET;
          return { ok: true, status: 200, body: textBody("ripgrep") };
        },
      });
      expect(calls).toBe(3);
      expect(readFileSync(dest, "utf8")).toBe("ripgrep");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("does not retry an HTTP 404", async () => {
    const dir = mkdtempSync(join(tmpdir(), "ensure-rg-"));
    const dest = join(dir, "rg.tar.gz");
    let calls = 0;
    try {
      await expect(
        downloadWithFetch("https://example.test/missing.tar.gz", dest, {
          attempts: 3,
          sleep: async () => {},
          fetchImpl: async () => {
            calls += 1;
            return { ok: false, status: 404, body: null };
          },
        }),
      ).rejects.toThrow(/HTTP 404/);
      expect(calls).toBe(1);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

import "../src/i18n";
import { expect, test } from "bun:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  SyncApiError,
  getSyncStatus,
  listSyncSources,
  presentSyncState,
} from "../src/lib/sync-api";
import { UnifiedDiffViewer, parseUnifiedDiff } from "../src/library/sync/UnifiedDiffViewer";
import { SourceIcon } from "../src/library/sync/source-icon";

test("C5e parseUnifiedDiff and UnifiedDiffViewer keep diff content inert and accurate", () => {
  const patch = "@@ -1,2 +1,2 @@\n unchanged\n-old <script>x</script>\n+new line";
  const parsed = parseUnifiedDiff(patch);
  expect(parsed.filter((l) => l.kind === "added").length).toBe(1);
  expect(parsed.filter((l) => l.kind === "removed").length).toBe(1);

  const html = renderToStaticMarkup(
    createElement(UnifiedDiffViewer, { diff: { path: "docs/a.md", patch, truncated: true } }),
  );
  expect(html).toContain("docs/a.md");
  expect(html).toContain("&lt;script&gt;x&lt;/script&gt;");
  expect(html).not.toContain("<script>");
  expect(html).toContain("+1");
});

test("C5e offline sync client fails closed with SyncApiError(501) and presents all states", async () => {
  expect(presentSyncState("unlinked").label).toBe("Not connected");
  expect(presentSyncState("conflict").tone).toBe("error");
  expect(renderToStaticMarkup(createElement(SourceIcon, { source: "github" }))).toContain("<svg");

  await expect(getSyncStatus("demo")).rejects.toBeInstanceOf(SyncApiError);
  await expect(listSyncSources()).rejects.toMatchObject({ status: 501 });
});

import "../src/i18n";
import { expect, test } from "bun:test";
import { QueryClient } from "@tanstack/react-query";
import { createFileBrowserStore } from "../src/library/file-browser/store/create";
import { registerBrowserDataSource } from "../src/library/file-browser/store/vanilla";
import {
  decodeFileBrowserRoutePath,
  getFileBrowserDirectoryAncestors,
  getFileBrowserRouteLogicalPath,
  getFileBrowserUrlPath,
} from "../src/lib/file-browser-routing";
import { getNextBrowserSelection } from "../src/lib/file-browser-selection";
import { mergeTreeNodesPreservingLoadedChildren } from "../src/lib/file-browser-tree";
import { getFileBrowserWatchPaths } from "../src/lib/file-browser-watch";

test("C5d store loads host-registered read-only tree and rejects unauthorized writes offline", async () => {
  const apiBase = "/pa-test/library";
  registerBrowserDataSource(apiBase, {
    listTree: async () => [
      {
        name: "docs",
        path: "library/docs",
        type: "directory",
        children: [{ name: "notes.md", path: "library/docs/notes.md", type: "file" }],
      },
    ],
    readFile: async (path) =>
      path === "library/docs/notes.md"
        ? {
            path,
            kind: "text",
            mimeType: "text/markdown",
            content: "# Notes",
            editable: false,
            size: 7,
            assetUrl: null,
          }
        : null,
  });
  try {
    const store = createFileBrowserStore({
      apiBasePath: apiBase,
      logicalRootPath: "library",
      rootLabel: "Library",
      initialSelectedFolderPath: null,
      queryClient: new QueryClient(),
      navigate: () => {},
      getRouteSnapshot: () => ({ pathname: "/library", search: "", hash: "" }),
      t: ((key: string) => key) as never,
      embedded: true,
    });
    const nodes = await store.getState().tree.loadRoot();
    expect(nodes.length).toBe(1);
    expect(store.getState().tree.rootLoaded).toBe(true);

    const loadResult = await store.getState().file.loadFile("library/docs/notes.md");
    expect(loadResult).toBe("loaded");
    expect(store.getState().file.selectedFile?.content).toBe("# Notes");

    const writeResult = await store.getState().file.writeFileContent({
      commit: true,
      contentToSave: "changed",
      path: "library/docs/notes.md",
    });
    expect(writeResult.success).toBe(false);
  } finally {
    registerBrowserDataSource(apiBase, null);
  }
});

test("C5d routing, selection, tree merge and watch paths preserve Rome behavior", () => {
  expect(decodeFileBrowserRoutePath("a/b%20c/doc.md")).toBe("a/b c/doc.md");
  expect(decodeFileBrowserRoutePath("../escape")).toBeNull();
  expect(getFileBrowserRouteLogicalPath("projects", "demo/readme.md")).toBe("projects/demo/readme.md");
  expect(getFileBrowserUrlPath("projects", "projects/demo/readme.md")).toBe("/projects/demo/readme.md");
  expect(getFileBrowserDirectoryAncestors("projects/a/b/file.txt", "projects")).toEqual([
    "projects/a",
    "projects/a/b",
  ]);

  const ranged = getNextBrowserSelection({
    additive: false,
    anchorPath: "a",
    orderedPaths: ["a", "b", "c", "d"],
    range: true,
    selectedPaths: ["a"],
    targetPath: "c",
  });
  expect(ranged.selectedPaths).toEqual(["a", "b", "c"]);

  const merged = mergeTreeNodesPreservingLoadedChildren(
    [{ name: "dir", path: "p/dir", type: "directory" }],
    [{ name: "dir", path: "p/dir", type: "directory", children: [{ name: "x", path: "p/dir/x", type: "file" }] }],
    { preserveChildrenForPaths: new Set(["p/dir"]) },
  );
  expect(merged[0].children?.length).toBe(1);

  expect(
    getFileBrowserWatchPaths("projects", ["projects/a"], {
      selectedFilePath: "projects/a/sub/f.md",
    }),
  ).toEqual(["projects", "projects/a", "projects/a/sub"]);
});

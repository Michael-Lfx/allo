"use client";

import { Fragment, useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  File,
  FileAudio,
  FileCode2,
  FileImage,
  FileJson,
  FilePlus,
  FileText,
  FileVideo,
  Folder,
  FolderPlus,
  FolderUp,
  LayoutGrid,
  ListIcon as List,
  Ellipsis,
  Plus,
  Search,
  Upload,
  type LucideIcon,
} from "@flowy/design-system";
import { Spinner } from "@flowy/design-system";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import { IconButton } from "@flowy/design-system";
import { Input } from "@flowy/design-system";
import { SegmentedControl } from "@flowy/design-system";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@flowy/design-system";
import { useLongPressMenu } from "../hooks/use-long-press-menu";
import { cn, isImeCompositionEvent } from "@flowy/design-system";
import { FileActionSheet, type ContextMenuActions } from "./file-browser/ContextMenu";
import { useContextMenuActions } from "./file-browser/hooks/useContextMenuActions";

type PaneFile = { id: string; name: string; path: string; text: string };
export type FilesPaneNode = { name: string; path: string } & (
  | { type: "file"; id: string }
  | { type: "directory"; id?: never }
);

// Folder keys are local navigation state. Only the original path can be copied.
export function paneNodes(rows: PaneFile[], path: string, query: string): FilesPaneNode[] {
  const directories = new Set<string>();
  const nodes: FilesPaneNode[] = [];
  const term = query.trim().toLowerCase();
  for (const row of rows) {
    const key = "/" + row.path.split(/[/\\]/).filter(Boolean).join("/");
    if (!key.startsWith(path + "/")) continue;
    const rest = key.slice(path.length + 1);
    if (term) {
      if (![row.name, row.path, row.text].some(value => value.toLowerCase().includes(term))) continue;
    } else if (rest.includes("/")) {
      const name = rest.split("/")[0];
      const child = path + "/" + name;
      if (!directories.has(child)) nodes.push({ type: "directory", name, path: child });
      directories.add(child);
      continue;
    }
    nodes.push({ type: "file", name: row.name, id: row.id, path: row.path });
  }
  return nodes;
}

function fileIconFor(name: string): LucideIcon {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "apng"].includes(ext)) return FileImage;
  if (["mp4", "mov", "m4v", "ogv", "webm"].includes(ext)) return FileVideo;
  if (["aac", "flac", "m4a", "mp3", "oga", "ogg", "opus", "wav", "weba"].includes(ext))
    return FileAudio;
  if (["pdf", "docx", "md", "mdx", "txt"].includes(ext)) return FileText;
  if (ext === "json") return FileJson;
  if (
    [
      "yaml",
      "yml",
      "ts",
      "tsx",
      "js",
      "jsx",
      "mjs",
      "cjs",
      "css",
      "scss",
      "html",
      "py",
      "rs",
      "go",
      "toml",
      "sh",
      "lock",
    ].includes(ext)
  )
    return FileCode2;
  return File;
}

function sortFileNodes(nodes: FilesPaneNode[]): FilesPaneNode[] {
  return [...nodes].sort((a, b) => {
    if (a.type !== b.type) return a.type === "directory" ? -1 : 1;
    return a.name.localeCompare(b.name);
  });
}

function getBreadcrumbChain(path: string, logicalRootPath: string): string[] {
  if (path === logicalRootPath || !path.startsWith(`${logicalRootPath}/`)) {
    return [logicalRootPath];
  }
  const relativePath = path.slice(logicalRootPath.length + 1);
  const segments = relativePath.split("/").filter(Boolean);
  const chain = [logicalRootPath];
  for (let i = 0; i < segments.length; i += 1) {
    chain.push(`${logicalRootPath}/${segments.slice(0, i + 1).join("/")}`);
  }
  return chain;
}

function getCrumbLabel(crumbPath: string): string {
  return crumbPath.split("/").pop() ?? crumbPath;
}

interface FilesPaneProps {
  className?: string;
  /**
   * Placeholder text for the search input. Passed in by the host (Shell), so
   * FilesPane doesn't need to know about specific logical-root names.
   */
  searchPlaceholder: string;
  rows: PaneFile[];
  rootLabel: string;
  onSelect: (id: string) => void;
  loading?: boolean;
  error?: boolean;
}

export function FilesPane({ className, searchPlaceholder, rows, rootLabel, onSelect, loading, error }: FilesPaneProps) {
  const { t } = useTranslation("files");
  const logicalRootPath = "";
  const [path, setPath] = useState(logicalRootPath);
  const [searchQuery, setSearchQuery] = useState("");
  const [view, setView] = useState<"list" | "grid">("list");
  const files = useMemo(() => loading || error ? null : paneNodes(rows, path, searchQuery),
    [rows, path, searchQuery, loading, error]);
  const contextMenuActions = useContextMenuActions({
    rootLabel, logicalRootPath,
    getPathKind: candidate => files?.find(node => node.path === candidate)?.type ?? null,
  });
  const [actionState, setActionState] = useState<{
    node: FilesPaneNode;
    paths: string[];
  } | null>(null);

  const openActions = useCallback(
    (node: FilesPaneNode) => {
      const paths = [node.path];
      setActionState({ node, paths });
    },
    [],
  );

  const handleNodeSelect = useCallback(
    (node: FilesPaneNode) => {
      if (node.type === "directory") {
        setPath(node.path);
        return;
      }
      onSelect(node.id);
    },
    [setPath, onSelect],
  );

  const sorted = useMemo(() => (files ? sortFileNodes(files) : []), [files]);
  const countLabel = files
    ? t("pane.items", { count: sorted.length })
    : loading
      ? t("pane.loading")
      : "";

  const crumbs = useMemo(() => getBreadcrumbChain(path, logicalRootPath), [path, logicalRootPath]);

  return (
    <section className={cn("flex min-h-0 min-w-0 flex-col", className)}>
      <Toolbar searchQuery={searchQuery} setSearchQuery={setSearchQuery} searchPlaceholder={searchPlaceholder} />
      <header className="mb-3 flex shrink-0 items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <Breadcrumb>
            <BreadcrumbList className="font-mono text-aux">
              {crumbs.map((crumbPath, i) => {
                const isLast = i === crumbs.length - 1;
                const label = getCrumbLabel(crumbPath) || rootLabel;
                return (
                  <Fragment key={crumbPath}>
                    <BreadcrumbItem className="min-w-0">
                      {isLast ? (
                        <BreadcrumbPage className="truncate">{label}</BreadcrumbPage>
                      ) : (
                        <button
                          type="button"
                          onClick={() => setPath(crumbPath)}
                          className="truncate rounded-4 text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                        >
                          {label}
                        </button>
                      )}
                    </BreadcrumbItem>
                    {!isLast && <BreadcrumbSeparator />}
                  </Fragment>
                );
              })}
            </BreadcrumbList>
          </Breadcrumb>
          <div className="text-aux mt-1 text-subtle-foreground">{countLabel}</div>
        </div>
        <SegmentedControl
          size="sm"
          aria-label={t("pane.viewLabel")}
          value={view}
          onValueChange={(next: string) => setView(next as "list" | "grid")}
          className="shrink-0"
          options={[
            {
              value: "list",
              icon: <List strokeWidth={1.6} />,
              label: <span className="sr-only">{t("pane.listView")}</span>,
            },
            {
              value: "grid",
              icon: <LayoutGrid strokeWidth={1.6} />,
              label: <span className="sr-only">{t("pane.gridView")}</span>,
            },
          ]}
        />
      </header>

      {error ? (
        <div className="mt-2 rounded-8 border border-dashed border-border p-6 text-center text-ui text-subtle-foreground">
          {t("pane.loadFailed")}
        </div>
      ) : loading && sorted.length === 0 ? (
        <div className="flex items-center justify-center gap-2 py-8 text-ui text-subtle-foreground">
          <Spinner size="sm" label={t("pane.loadingFiles")} />
          <span aria-hidden>{t("pane.loadingFiles")}</span>
        </div>
      ) : sorted.length === 0 ? (
        <div className="mt-2 rounded-8 border border-dashed border-border p-6 text-center text-ui text-subtle-foreground">
          <div className="text-muted-foreground">{t("pane.emptyTitle")}</div>
        </div>
      ) : view === "grid" ? (
        <div className="grid flex-1 grid-cols-[repeat(auto-fill,minmax(96px,1fr))] content-start gap-1 overflow-auto px-1 py-1">
          {sorted.map((node) => (
            <FileGridCard
              key={JSON.stringify([node.type, node.id ?? node.path])}
              node={node}
              onSelect={handleNodeSelect}
              onOpenActions={openActions}
            />
          ))}
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-auto">
          {sorted.map((node) => (
            <FileRow
              key={JSON.stringify([node.type, node.id ?? node.path])}
              node={node}
              onSelect={handleNodeSelect}
              onOpenActions={openActions}
              actions={contextMenuActions}
            />
          ))}
        </div>
      )}
      {actionState && (
        <FileActionSheet
          open
          title={contextMenuActions.labelActionsFor(actionState.node.name)}
          closeLabel={contextMenuActions.labelCloseActions}
          kind={actionState.node.type}
          path={actionState.node.path}
          paths={actionState.paths}
          actions={contextMenuActions}
          onClose={() => setActionState(null)}
        />
      )}
    </section>
  );
}

function Toolbar({ searchPlaceholder, searchQuery, setSearchQuery }: {
  searchPlaceholder: string;
  searchQuery: string;
  setSearchQuery: (value: string) => void;
}) {
  const { t } = useTranslation("files");
  return (
    <div className="mb-3 flex shrink-0 items-center gap-2">
      <div className="relative flex flex-1 items-center">
        <Search
          size={14}
          strokeWidth={1.8}
          aria-hidden="true"
          className="pointer-events-none absolute left-3 text-subtle-foreground"
        />
        <Input
          type="text"
          placeholder={searchPlaceholder}
          value={searchQuery}
          onChange={(event) => setSearchQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !isImeCompositionEvent(event))
              event.preventDefault();
          }}
          className="flex-1 pl-8"
          aria-label={t("header.search")}
        />
      </div>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <IconButton
            size="sm"
            disabled
            label={t("sidebar.new")}
            icon={<Plus strokeWidth={1.8} aria-hidden="true" />}
            className="text-muted-foreground hover:bg-surface-muted hover:text-foreground"
          />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" sideOffset={6} className="min-w-[10rem]">
          <DropdownMenuItem disabled>
            <FilePlus size={14} strokeWidth={1.6} aria-hidden="true" />
            <span>{t("sidebar.newFile")}</span>
          </DropdownMenuItem>
          <DropdownMenuItem disabled>
            <FolderPlus size={14} strokeWidth={1.6} aria-hidden="true" />
            <span>{t("sidebar.newFolder")}</span>
          </DropdownMenuItem>
          <DropdownMenuItem disabled>
            <Upload size={14} strokeWidth={1.6} aria-hidden="true" />
            <span>{t("contextMenu.uploadFiles")}</span>
          </DropdownMenuItem>
          <DropdownMenuItem disabled>
            <FolderUp size={14} strokeWidth={1.6} aria-hidden="true" />
            <span>{t("contextMenu.uploadFolder")}</span>
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

const ROW_CLASS =
  "flex w-full items-center gap-2 rounded-8 px-2 py-1 text-left text-foreground hover:bg-surface-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

const CARD_CLASS =
  "flex min-h-24 w-full flex-col items-center gap-2 rounded-8 px-2 py-3 text-foreground transition-colors hover:bg-surface-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

function MoreActionsButton({
  node,
  actions,
  onOpenActions,
  className,
}: {
  node: FilesPaneNode;
  actions: ContextMenuActions;
  onOpenActions: (node: FilesPaneNode) => void;
  className?: string;
}) {
  const label = actions.labelMoreActions(node.name);
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-lg"
      aria-label={label}
      title={label}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => {
        event.stopPropagation();
        onOpenActions(node);
      }}
      className={cn(
        "text-muted-foreground hover:bg-surface-muted hover:text-foreground dark:hover:bg-surface-muted",
        className,
      )}
    >
      <Ellipsis className="size-5" aria-hidden />
    </Button>
  );
}

export function FileRow({
  node,
  onSelect,
  onOpenActions,
  actions,
}: {
  node: FilesPaneNode;
  onSelect: (node: FilesPaneNode) => void;
  onOpenActions: (node: FilesPaneNode) => void;
  actions: ContextMenuActions;
}) {
  const isDir = node.type === "directory";
  const Icon = isDir ? Folder : fileIconFor(node.name);
  const longPress = useLongPressMenu({ canOpen: true, onOpen: () => onOpenActions(node) });
  return (
    <div
      className="flex w-full select-none items-stretch rounded-8"
      style={{ WebkitTouchCallout: "none" }}
      onClickCapture={longPress.suppressActivationClick}
      {...longPress.triggerProps}
    >
      <button
        type="button"
        onClick={() => onSelect(node)}
        className={cn(ROW_CLASS, "min-h-11 min-w-0 flex-1")}
      >
        <Icon
          size={16}
          strokeWidth={1.6}
          className={isDir ? "shrink-0 text-brand" : "shrink-0 text-muted-foreground"}
          aria-hidden="true"
        />
        <span className="min-w-0 flex-1 truncate text-ui">{node.name}</span>
      </button>
      <MoreActionsButton node={node} actions={actions} onOpenActions={onOpenActions} />
    </div>
  );
}

export function FileGridCard({
  node,
  onSelect,
  onOpenActions,
}: {
  node: FilesPaneNode;
  onSelect: (node: FilesPaneNode) => void;
  onOpenActions: (node: FilesPaneNode) => void;
}) {
  const isDir = node.type === "directory";
  const Icon = isDir ? Folder : fileIconFor(node.name);
  const longPress = useLongPressMenu({ canOpen: true, onOpen: () => onOpenActions(node) });
  return (
    <div
      className="relative select-none rounded-8"
      style={{ WebkitTouchCallout: "none" }}
      onClickCapture={longPress.suppressActivationClick}
      {...longPress.triggerProps}
    >
      <button type="button" onClick={() => onSelect(node)} className={CARD_CLASS}>
        <Icon
          size={32}
          strokeWidth={1.4}
          className={isDir ? "text-brand" : "text-muted-foreground"}
          aria-hidden="true"
        />
        <span className="w-full truncate text-center text-aux">{node.name}</span>
      </button>
    </div>
  );
}

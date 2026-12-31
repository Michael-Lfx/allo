import {
  CircleCheck,
  CircleDot,
  CircleDotDashed,
  CircleSlash,
  CircleX,
  GitCommitHorizontal,
  GitMerge,
  GitPullRequest,
  GitPullRequestClosed,
  GitPullRequestDraft,
  Star,
  TriangleAlert,
  type LucideIcon,
} from "@flowy/design-system";
import { type ReactNode, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
type GithubChanges = { additions: number; deletions: number };
type GithubChecks = "passed" | "failed" | "running";
type GithubItemStatus = "open" | "draft" | "merged" | "closed" | "completed" | "not_planned";
type GithubMergeState = "ready" | "conflicts" | "changes_requested" | "review_required" | "behind" | "blocked" | "checking";
type GithubPerson = {name: string; avatarUrl: string | null};
type LinkPreview = {repo: string} & (
  | {kind: "github_repo"; description: string | null; private: boolean; stars: number; language: string | null; ownerAvatarUrl: string | null}
  | ({title: string; author: GithubPerson | null; changes?: GithubChanges} & (
    | {kind:"github_commit"; sha: string; committedAt: string}
    | {kind:"github_issue" | "github_pull"; number: number; status: GithubItemStatus; createdAt: string; checks?: GithubChecks; merge?: GithubMergeState}
  ))
);
import { Timestamp } from "@flowy/design-system";
import { InertLink as MarkdownLink, type MarkdownLinkProps } from "@flowy/design-system/markdown";
import { Avatar, AvatarFallback, AvatarImage } from "@flowy/design-system";
import { Badge } from "@flowy/design-system";
import { HoverCard, HoverCardContent, HoverCardTrigger } from "@flowy/design-system";

import { cn } from "@flowy/design-system";

/** A card requires metadata supplied with this exact URL. Hovering never requests it. */
export function LinkWithPreview({metadata, ...props}: MarkdownLinkProps & {
  href: string; metadata?: {href:string; preview:LinkPreview};
}) {
  const [open, setOpen] = useState(false);
  // Asked only once the pointer has rested on the link, never as it is drawn,
  // and kept after so the card can fade out.
  const [asked, setAsked] = useState(false);
  // A tap focuses the link, and focus opens the card: a touch opens nothing,
  // and the link opens as before.
  const touched = useRef(false);
  if (!metadata || metadata.href !== props.href) return <MarkdownLink {...props} />;
  return (
    <HoverCard
      open={open}
      onOpenChange={(next) => {
        if (next && touched.current) return;
        setOpen(next);
        if (next) setAsked(true);
      }}
    >
      <HoverCardTrigger asChild>
        <span
          onPointerDown={(event) => {
            touched.current = event.pointerType === "touch";
          }}
          onPointerEnter={(event) => {
            if (event.pointerType !== "touch") touched.current = false;
          }}
        >
          <MarkdownLink {...props} />
        </span>
      </HoverCardTrigger>
      {asked && <PreviewContent preview={metadata.preview} />}
    </HoverCard>
  );
}

/** The card for `href`, drawn only when core has one. */
function PreviewContent({preview}: {preview:LinkPreview}) {
  if (!preview) return null;
  return (
    <HoverCardContent data-link-preview={preview.kind}>
      <LinkPreviewCard preview={preview} />
    </HoverCardContent>
  );
}

export function LinkPreviewCard({ preview }: { preview: LinkPreview }) {
  switch (preview.kind) {
    case "github_issue":
    case "github_pull":
      return (
        <>
          <Title>{preview.title}</Title>
          <Aux>
            {preview.repo} #{preview.number}
          </Aux>
          <Byline person={preview.author} at={preview.createdAt} />
          <div className="flex items-center gap-2">
            <StatusBadge status={preview.status} pull={preview.kind === "github_pull"} />
            {preview.changes && <Changes changes={preview.changes} />}
          </div>
          <Standing checks={preview.checks} merge={preview.merge} />
        </>
      );
    case "github_commit":
      return (
        <>
          <Title>{preview.title}</Title>
          <Aux className="flex items-center gap-1">
            <GitCommitHorizontal aria-hidden className="size-4 shrink-0" />
            <span className="min-w-0 truncate">
              {preview.repo}@{preview.sha.slice(0, 7)}
            </span>
          </Aux>
          <Byline person={preview.author} at={preview.committedAt} />
          {preview.changes && <Changes changes={preview.changes} />}
        </>
      );
    case "github_repo":
      return <RepoCard preview={preview} />;
  }
}

function RepoCard({ preview }: { preview: Extract<LinkPreview, { kind: "github_repo" }> }) {
  const { t, i18n } = useTranslation("chat");
  const stars = new Intl.NumberFormat(i18n.language, { notation: "compact" }).format(preview.stars);
  return (
    <>
      <div className="flex min-w-0 items-center gap-2">
        <PersonAvatar name={preview.repo} url={preview.ownerAvatarUrl} />
        <Title className="min-w-0 truncate">{preview.repo}</Title>
        {preview.private && (
          <Badge variant="outline" className="shrink-0">
            {t("linkPreview.private")}
          </Badge>
        )}
      </div>
      {preview.description && <Aux className="line-clamp-3">{preview.description}</Aux>}
      <Aux className="flex items-center gap-3">
        <span
          className="flex items-center gap-1"
          aria-label={t("linkPreview.stars", { count: preview.stars })}
        >
          <Star aria-hidden className="size-3.5" />
          {stars}
        </span>
        {preview.language && <span>{preview.language}</span>}
      </Aux>
    </>
  );
}

function Title({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <p className={cn("line-clamp-3 text-section break-words text-foreground", className)}>
      {children}
    </p>
  );
}

function Aux({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <div className={cn("text-aux break-words text-muted-foreground", className)}>{children}</div>
  );
}

function PersonAvatar({ name, url }: { name: string; url: string | null }) {
  return (
    <Avatar size="sm" className="size-5">
      {url?.startsWith("blob:") && <AvatarImage src={url} alt="" />}
      <AvatarFallback className="text-aux">{name.slice(0, 1).toUpperCase()}</AvatarFallback>
    </Avatar>
  );
}

function Byline({ person, at }: { person: GithubPerson | null; at: string }) {
  return (
    <Aux className="flex min-w-0 items-center gap-1">
      {person && (
        <>
          <PersonAvatar name={person.name} url={person.avatarUrl} />
          <span className="min-w-0 truncate">{person.name}</span>
          <span aria-hidden>·</span>
        </>
      )}
      <Timestamp value={at} format="relative" className="shrink-0" />
    </Aux>
  );
}

/** The lines added and removed, as GitHub shows them: +12 in green, −3 in red. */
function Changes({ changes }: { changes: GithubChanges }) {
  const { t, i18n } = useTranslation("chat");
  const number = new Intl.NumberFormat(i18n.language);
  const additions = number.format(changes.additions);
  const deletions = number.format(changes.deletions);
  return (
    <span data-changes className="flex shrink-0 items-center gap-2 text-aux tabular-nums">
      <span className="sr-only">
        {t("linkPreview.changes", { count: changes.additions, additions, deletions })}
      </span>
      <span aria-hidden className="text-success-fg">
        +{additions}
      </span>
      <span aria-hidden className="text-destructive-fg">
        −{deletions}
      </span>
    </span>
  );
}

const CHECKS: Record<GithubChecks, { icon: LucideIcon; tone: string }> = {
  passed: { icon: CircleCheck, tone: "text-success-fg" },
  failed: { icon: CircleX, tone: "text-destructive-fg" },
  running: { icon: CircleDotDashed, tone: "text-warning-fg" },
};

const MERGE: Record<GithubMergeState, { icon: LucideIcon; tone: string }> = {
  ready: { icon: GitMerge, tone: "text-success-fg" },
  conflicts: { icon: TriangleAlert, tone: "text-destructive-fg" },
  changes_requested: { icon: CircleSlash, tone: "text-destructive-fg" },
  review_required: { icon: CircleSlash, tone: "text-warning-fg" },
  behind: { icon: CircleSlash, tone: "text-warning-fg" },
  blocked: { icon: CircleSlash, tone: "text-warning-fg" },
  checking: { icon: CircleDotDashed, tone: "text-muted-foreground" },
};

/** An open pull request's CI checks and whether it can merge. */
function Standing({ checks, merge }: { checks?: GithubChecks; merge?: GithubMergeState }) {
  const { t } = useTranslation("chat");
  if (!checks && !merge) return null;
  return (
    <Aux className="flex flex-wrap items-center gap-x-3 gap-y-1">
      {checks && (
        <span data-checks={checks} className="flex items-center gap-1">
          <Mark {...CHECKS[checks]} />
          {t(`linkPreview.checks.${checks}`)}
        </span>
      )}
      {merge && (
        <span data-merge={merge} className="flex items-center gap-1">
          <Mark {...MERGE[merge]} />
          {t(`linkPreview.merge.${merge}`)}
        </span>
      )}
    </Aux>
  );
}

function Mark({ icon: Icon, tone }: { icon: LucideIcon; tone: string }) {
  return <Icon aria-hidden className={cn("size-3.5 shrink-0", tone)} />;
}

const STATUS: Record<
  GithubItemStatus,
  { variant: "success" | "info" | "destructive" | "muted"; issue: LucideIcon; pull: LucideIcon }
> = {
  open: { variant: "success", issue: CircleDot, pull: GitPullRequest },
  draft: { variant: "muted", issue: CircleDot, pull: GitPullRequestDraft },
  merged: { variant: "info", issue: CircleCheck, pull: GitMerge },
  closed: { variant: "destructive", issue: CircleCheck, pull: GitPullRequestClosed },
  completed: { variant: "info", issue: CircleCheck, pull: CircleCheck },
  not_planned: { variant: "muted", issue: CircleSlash, pull: CircleSlash },
};

function StatusBadge({ status, pull }: { status: GithubItemStatus; pull: boolean }) {
  const { t } = useTranslation("chat");
  const { variant, issue, pull: pullIcon } = STATUS[status];
  const Icon = pull ? pullIcon : issue;
  return (
    <Badge variant={variant} data-status={status} className="gap-1">
      <Icon aria-hidden className="size-3.5" />
      {t(`linkPreview.status.${status}`)}
    </Badge>
  );
}

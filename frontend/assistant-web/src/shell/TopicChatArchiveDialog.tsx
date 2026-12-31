import type { TopicWorkSnapshot } from "./TopicChatDeleteDialog";
import { type ReactNode, useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { RomeConfirmDialog } from "../components/rome-confirm-dialog";
import {
  DELETE_CHOICE_KEYS,
  TopicChatWorkChoice,
  useTopicChatWorkItems,
} from "./TopicChatDeleteDialog";

/** What the open dialog asks about, read before it opens so it never changes while up. */
type Asking =
  | { kind: "archive"; work: TopicWorkSnapshot }
  | { kind: "unarchive"; follows: NonNullable<TopicWorkSnapshot["movedFollows"]> };

const UNARCHIVE_CHOICE_KEYS = {
  moveBack: {
    label: "recentChats.topicChatUnarchiveMoveBack",
    hint: "recentChats.topicChatUnarchiveMoveBackHint",
  },
  keep: {
    label: "recentChats.topicChatUnarchiveKeep",
    hint: "recentChats.topicChatUnarchiveKeepHint",
  },
} as const;

export function useTopicChatArchive({
  chatId,
  name,
  topic,
  snapshot,
  onArchive,
  onUnarchive,
}: {
  chatId: string | null;
  /** The chat's name as the person sees it. */
  name: string;
  topic: boolean;
  snapshot?: TopicWorkSnapshot;
  onArchive: (stopWork: boolean) => void;
  onUnarchive: (moveFollowsBack: boolean) => void;
}): { archive: () => Promise<void>; unarchive: () => Promise<void>; dialog: ReactNode } {
  const [source, setSource] = useState<TopicWorkSnapshot>();
  const [asking, setAsking] = useState<Asking | null>(null);
  // Closing keeps what it asked, so the dialog does not change as it closes.
  const [open, setOpen] = useState(false);
  const ask = (next: Asking) => {
    setSource(snapshot);
    setAsking(next);
    setOpen(true);
  };
  const current = topic && snapshot?.chatId === chatId ? snapshot : null;
  const archive = useCallback(async () => {
    if (!current) return;
    ask({ kind: "archive", work: current });
  }, [current]);
  const unarchive = useCallback(async () => {
    if (!current) return;
    ask({ kind: "unarchive", follows: current.movedFollows ?? [] });
  }, [current]);
  const dialog = chatId ? (
    <TopicChatArchiveDialog
      chatId={chatId}
      name={name}
      key={chatId}
      asking={source === current ? asking : null}
      open={open}
      onCancel={() => setOpen(false)}
      onArchive={(stopWork) => {
        setOpen(false);
        onArchive(stopWork);
      }}
      onUnarchive={(moveBack) => {
        setOpen(false);
        onUnarchive(moveBack);
      }}
    />
  ) : null;
  return { archive, unarchive, dialog };
}

export function TopicChatArchiveDialog({
  chatId,
  name,
  asking,
  open,
  onCancel,
  onArchive,
  onUnarchive,
}: {
  chatId?: string;
  name: string;
  asking: Asking | null;
  open: boolean;
  onCancel: () => void;
  onArchive?: (stopWork: boolean) => void;
  onUnarchive?: (moveBack: boolean) => void;
}) {
  const { t } = useTranslation("common");
  const [work, setWork] = useState<"move" | "stop">("move");
  const [follows, setFollows] = useState<"moveBack" | "keep">("moveBack");
  const archiving = asking?.kind === "archive";
  const items = useTopicChatWorkItems(
    archiving ? asking.work.follows : asking?.kind === "unarchive" ? asking.follows : [],
    archiving ? asking.work.openTasks : [],
  );
  const reset = () => {
    setWork("move");
    setFollows("moveBack");
  };
  return (
    <RomeConfirmDialog
      open={open && (asking !== null || !onArchive)}
      dismissible={!onArchive}
      confirmDisabled={!asking || !onArchive || !onUnarchive}
      title={t(
        !asking || archiving ? "recentChats.topicChatArchiveTitle" : "recentChats.topicChatUnarchiveTitle",
        { name },
      )}
      description={!asking ? t("recentChats.archiveUnavailable") : t(
        archiving ? "recentChats.topicChatArchiveWithWork" : "recentChats.topicChatUnarchiveMoved",
      )}
      confirmLabel={t(!asking || archiving ? "recentChats.archive" : "recentChats.unarchive")}
      onCancel={() => {
        reset();
        onCancel();
      }}
      onConfirm={() => {
        reset();
        if (archiving) onArchive?.(work === "stop");
        else if (asking) onUnarchive?.(follows === "moveBack");
      }}
    >
      {archiving ? (
        <TopicChatWorkChoice
          id={`topic-archive-${chatId}`}
          items={items}
          question={t("recentChats.topicChatDeleteChoice")}
          value={work}
          onChange={(next) => setWork(next === "stop" ? "stop" : "move")}
          choices={(["move", "stop"] as const).map((value) => ({
            value,
            label: t(DELETE_CHOICE_KEYS[value].label),
            hint: t(DELETE_CHOICE_KEYS[value].hint),
          }))}
        />
      ) : asking ? (
        <TopicChatWorkChoice
          id={`topic-unarchive-${chatId}`}
          items={items}
          question={t("recentChats.topicChatDeleteChoice")}
          value={follows}
          onChange={(next) => setFollows(next === "keep" ? "keep" : "moveBack")}
          choices={(["moveBack", "keep"] as const).map((value) => ({
            value,
            label: t(UNARCHIVE_CHOICE_KEYS[value].label),
            hint: t(UNARCHIVE_CHOICE_KEYS[value].hint),
          }))}
        />
      ) : null}
    </RomeConfirmDialog>
  );
}

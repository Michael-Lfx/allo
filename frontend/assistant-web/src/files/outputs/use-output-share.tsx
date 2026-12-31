import type { ReactNode } from "react";
import type { FileAction } from "../file-actions";
import { useTranslation } from "react-i18next";
import { toast } from "@flowy/design-system";
import { useConfirm } from "../../components/rome-confirm-dialog";
import { useCopyFeedback } from "../../chat/use-copy-feedback";
import { type ChatOutput } from "./chat-outputs";
import { fileShareActions } from "./OutputActions";

type ChatOutputShareLink = { id?: string; url?: string; stale: boolean };

/** A file a menu can share: an output, or a project file. */
export interface ShareableFile {
  name: string;
  shareable?: boolean;
  missing?: boolean;
  share?: ChatOutputShareLink | null;
}

/** What a file's menu does with the file's share link. */
export interface FileShareActions<T extends ShareableFile = ChatOutput> {
  /** Makes the file's link, after a question, and copies it. */
  share: (file: T) => void;
  /** Copies the link the file has, leaving its copy as it is. */
  copyLink: (file: T) => void;
  /** Gives the link a copy of the file as it is now, after a question, and copies it. */
  update: (file: T) => void;
  /** Revokes the link, after a question. */
  stop: (file: T) => void;
}

/** What an output's menu does with the file's share link. */
export type OutputShareActions = FileShareActions<ChatOutput>;

// There is no PA sharing capability. No confirmation or write is offered
// unless the host supplies actions for this exact output.
export function useOutputShare(
  chatId: string,
  actions?: OutputShareActions,
): { dialog: ReactNode; actions: OutputShareActions | undefined } {
  const share = useFileShare<ChatOutput>({
    post: async (output, update) => {
      if (!actions) throw new Error("Sharing unavailable");
      if (update) actions.update(output);
      else actions.share(output);
      return output.share?.url ? { url: output.share.url } : null;
    },
    revoke: async (output) => {
      if (!actions) throw new Error("Sharing unavailable");
      actions.stop(output);
    },
    copyExisting: (output) => actions?.copyLink(output),
    refresh: () => {},
  });
  if (!chatId || !actions) return { dialog: null, actions: undefined };
  return { dialog: share.dialog, actions: share };
}

/**
 * The share link entries of project file `path`'s menu. PA has no public share
 * capability, so `actions` stays empty until a host supplies share state.
 */
export function useProjectFileShare(
  chatId: string | null,
  path: string | null,
): { actions: FileAction[]; element: ReactNode; onOpen: () => void } {
  const { t } = useTranslation("chat");
  const enabled = chatId !== null && path?.startsWith("projects/") === true;
  const share = useFileShare<ShareableFile & { path: string }>({
    post: async () => null,
    revoke: async () => {},
    refresh: () => {},
  });
  const actions =
    enabled && path
      ? fileShareActions(
          {
            path,
            name: path.slice(path.lastIndexOf("/") + 1),
            shareable: false,
            share: null,
          },
          share,
          t,
        )
      : [];
  return { actions, element: share.dialog, onOpen: () => {} };
}

/**
 * The share link actions of a menu's files, which `post` shares and `refresh`
 * reads again after each change. Render `dialog` once beside the menu.
 */
function useFileShare<T extends ShareableFile>({
  post: postFile,
  revoke,
  copyExisting,
  refresh,
}: {
  post: (file: T, update: boolean) => Promise<{ url: string } | null>;
  revoke: (file: T) => Promise<void>;
  copyExisting?: (file: T) => void;
  refresh: () => void;
}): FileShareActions<T> & { dialog: ReactNode } {
  const { t } = useTranslation("chat");
  const { confirm, dialog } = useConfirm();
  const { copy } = useCopyFeedback();

  const copyUrl = async (url: string, done: "copied" | "updated") => {
    if (await copy(url)) {
      toast.success(t(`outputs.share.${done}`), { description: url });
    } else {
      toast.info(t("outputs.share.copyFailed"), { description: url, duration: Infinity });
    }
  };

  const post = async (output: T, update: boolean) => {
    try {
      const link = await postFile(output, update);
      if (link?.url) await copyUrl(link.url, update ? "updated" : "copied");
    } catch {
      toast.error(t("outputs.share.failed"));
    } finally {
      refresh();
    }
  };

  const stopSharing = async (output: T) => {
    if (!output.share) return;
    try {
      await revoke(output);
      toast.success(t("outputs.share.stopped"));
    } catch {
      toast.error(t("outputs.share.stopFailed"));
    } finally {
      refresh();
    }
  };

  return {
    share: (output) =>
      confirm(
        {
          title: t("outputs.share.title", { name: output.name }),
          description: t("outputs.share.body"),
          confirmLabel: t("outputs.share.create"),
          destructive: false,
        },
        () => void post(output, false),
      ),
    copyLink: (output) => {
      if (copyExisting) copyExisting(output);
      else if (output.share?.url) void copyUrl(output.share.url, "copied");
    },
    update: (output) =>
      confirm(
        {
          title: t("outputs.share.updateTitle", { name: output.name }),
          description: t("outputs.share.updateBody"),
          confirmLabel: t("outputs.share.update"),
          destructive: false,
        },
        () => void post(output, true),
      ),
    stop: (output) =>
      confirm(
        {
          title: t("outputs.share.stopTitle", { name: output.name }),
          description: t("outputs.share.stopBody"),
          confirmLabel: t("outputs.share.stop"),
        },
        () => void stopSharing(output),
      ),
    dialog,
  };
}

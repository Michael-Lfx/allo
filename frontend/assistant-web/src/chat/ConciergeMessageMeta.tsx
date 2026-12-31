import { memo, useContext } from "react";
import { IconButton, Pin, Reply } from "@flowy/design-system";
import { useTranslation } from "react-i18next";
import { ReplyContext } from "./reply/context";
import { CopyMessageButton } from "./CopyMessageButton";
import { formatMessageTimestamp } from "./message-timestamp";

export const ConciergeMessageMeta = memo(function ConciergeMessageMeta({
  messageId, copyText, createdAt, size = "sm",
}: {
  messageId?: string;
  copyText: string;
  createdAt: string;
  size?: "xs" | "sm";
}) {
  const reply = useContext(ReplyContext);
  const { t } = useTranslation();
  const timestamp = formatMessageTimestamp(createdAt);
  return (
    // The buttons wrap as one group, so a row too narrow for the time and
    // all of them puts the time on its own line rather than breaking it.
    <div className="flex flex-wrap items-center">
      {timestamp ? (
        <time
          dateTime={createdAt}
          className="px-2 text-aux whitespace-nowrap text-muted-foreground"
        >
          {timestamp}
        </time>
      ) : null}
      <div className="flex items-center">
        {messageId && reply && <>
          <IconButton size={size} label={t("chat:reply.action")} icon={<Reply />}
            onClick={() => reply.select({ messageId, text: copyText })} />
          <IconButton size={size} label={t("chat:reply.pinUnavailable")} icon={<Pin />} disabled />
        </>}
        {copyText ? <CopyMessageButton text={copyText} size={size} /> : null}
      </div>
    </div>
  );
});

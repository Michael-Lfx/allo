import { memo } from "react";
import { CopyMessageButton } from "./CopyMessageButton";
import { formatMessageTimestamp } from "./message-timestamp";

export const ConciergeMessageMeta = memo(function ConciergeMessageMeta({
  copyText, createdAt, size = "sm",
}: {
  copyText: string;
  createdAt: string;
  size?: "xs" | "sm";
}) {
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
        {copyText ? <CopyMessageButton text={copyText} size={size} /> : null}
      </div>
    </div>
  );
});

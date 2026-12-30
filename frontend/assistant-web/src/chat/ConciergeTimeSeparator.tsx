import { formatMessageTimestamp } from "./message-timestamp";

// Rome starts a new stretch at a local day boundary or after an hour.
export function ConciergeTimeSeparator({ at, previous }: { at: string; previous?: string }) {
  const current = new Date(at);
  if (previous !== undefined) {
    const before = new Date(previous);
    if (!Number.isFinite(before.getTime()) ||
        (current.getTime() - before.getTime() < 3_600_000 && current.toDateString() === before.toDateString())) return null;
  }
  const label = formatMessageTimestamp(at);
  return label ? (
    <p className="-mb-2 text-center text-aux text-muted-foreground">
      <time dateTime={at}>{label}</time>
    </p>
  ) : null;
}

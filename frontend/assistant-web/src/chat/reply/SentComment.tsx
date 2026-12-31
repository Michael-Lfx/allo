import type { commentParts } from "./reply-draft";
type CommentPart = ReturnType<typeof commentParts>[number];
import { ChatMarkdown as Markdown } from "../ChatMarkdown";
import { CommentQuotes } from "./CommentQuotes";

/**
 * A comment as its message shows it (docs/domains/chats.md#comment): the
 * quotes, one per message, and the note under them. It sits at the top of the
 * bubble, under the reply's quote. The quotes and the note read at the
 * message's own type rather than the transcript's UI size; the quotes' bar and
 * muted ink set them apart from the note.
 */
export function SentComment({ part }: { part: CommentPart }) {
  return (
    <div data-comment data-quote-skip className="mb-2 flex min-w-0 flex-col gap-1 last:mb-0">
      {/* The quotes read at the message type, as the note under them does: the
          kit's prose root sets its size and line, and the quotes inherit them. */}
      <div className="rome-markdown rome-markdown-message min-w-0">
        <CommentQuotes
          quotes={part.quotes.map(({ text, ...quote }) => ({ ...quote, quote: text }))}
          lines={2}
          size="message"
        />
      </div>
      {part.note ? (
        <Markdown text={part.note} complete />
      ) : null}
    </div>
  );
}

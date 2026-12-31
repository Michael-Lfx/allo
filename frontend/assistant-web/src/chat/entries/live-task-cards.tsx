import { createContext, useContext } from "react";

type TaskCard =
  | { kind: "question" | "approval"; id: string; messageId?: string }
  | { kind: "unavailable" };

/**
 * The key a live card is kept under: an approval by its id, a question by the
 * message that asked it as well, since a later turn can ask again under the
 * same tool use id.
 */
export function cardKey(card: { kind: string; id?: string; messageId?: string }): string {
  return card.kind === "question"
    ? JSON.stringify(["question", card.messageId, card.id])
    : JSON.stringify([card.kind, card.id]);
}

/** Cards live events settled since the messages loaded, by {@link cardKey}. */
export type LiveTaskCards = ReadonlyMap<string, TaskCard>;

const LiveTaskCardsContext = createContext<LiveTaskCards>(new Map());

export const LiveTaskCardsProvider = LiveTaskCardsContext.Provider;

/** A task card's card as it stands now: the one a live event settled, else the loaded one. */
export function useLiveTaskCard(card: TaskCard | undefined): TaskCard | undefined {
  const live = useContext(LiveTaskCardsContext);
  if (!card || card.kind === "unavailable") return card;
  return live.get(cardKey(card)) ?? card;
}

import { createContext } from "react";

export type Quote = { messageId: string; text: string };
export const ReplyContext = createContext<{
  quote: Quote | null;
  select: (quote: Quote | null) => void;
} | null>(null);

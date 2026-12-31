import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { answerOutcome, SettledCard } from "./SettledCard";

export interface QuestionCardProps {
  waitId: string;
  prompt: string;
  readOnly?: boolean;
  /** The questions as the agent asked them (`render.props`). */
  props?: Record<string, unknown>;
  /** Prior submitted output when this instance already resolved. */
  result?: Record<string, unknown>;
  /** Shown at the top inside the card, such as the task it is for. */
  header?: ReactNode;
  /**
   * How it shows once answered or dismissed: folded to what it asked and how
   * it ended, opening to the whole card read-only (the default), or whole.
   */
  settled?: "fold" | "full";
}

export function QuestionCard({ settled = "fold", ...card }: QuestionCardProps) {
  const { t } = useTranslation("chat");
  card.props ??= { questions: [{question: card.prompt}] };
  if (settled === "fold" && card.result !== undefined) {
    const title = questionsOf(card.props).join(" · ");
    return (
      <SettledCard
        title={title || null}
        outcome={answerOutcome(t, card.result)}
        full={<WholeQuestionCard {...card} />}
      />
    );
  }
  return <WholeQuestionCard {...card} />;
}

/**
 * The agent asked something: the card core described from its questions,
 * drawn as every reader draws it. A question stored before cards were
 * described, or one whose description cannot be drawn, shows its questions
 * as a line.
 */
function WholeQuestionCard({
  waitId,
  readOnly,
  props,
  result,
  header,
}: Omit<QuestionCardProps, "settled">) {
  const { t } = useTranslation();
  const line = <QuestionLine props={props} />;
  const pending = !readOnly && result === undefined;
  return (
    <div data-question-card data-chat-card data-wait-id={waitId}
      data-chat-pending-card={pending ? "question" : undefined}
      className="w-full min-w-0 overflow-hidden rounded-12 border border-border bg-surface px-4 py-2">
      {header ? <div className="flex min-w-0 flex-col pb-2">{header}</div> : null}
      <strong className="truncate font-medium">{t("question")}</strong>
      {line}
      {pending && <p data-structured-unavailable className="mt-2 text-aux text-muted-foreground">
        {t("chat:review.single")}
      </p>}
    </div>
  );
}

function questionsOf(props?: Record<string, unknown>): string[] {
  const raw = props?.questions;
  return Array.isArray(raw)
    ? raw.flatMap((q) =>
        q && typeof q === "object" && typeof (q as { question?: unknown }).question === "string"
          ? [(q as { question: string }).question]
          : [],
      )
    : [];
}

function QuestionLine({ props }: { props?: Record<string, unknown> }) {
  const questions = questionsOf(props);
  return (
    <p className="whitespace-pre-line text-ui text-muted-foreground" data-question-line>
      {questions.join("\n")}
    </p>
  );
}

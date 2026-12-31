import { useTranslation } from "react-i18next";
import {
  formatCreditDollars,
  hasUsableRomeCredits,
} from "../../components/rome-credits-row";
import { Button } from "@flowy/design-system";

type Probe = "checking" | "absent";
type RomeCreditsView = Parameters<typeof hasUsableRomeCredits>[0];

export interface AiToolsCardProps {
  /** Only a confirmed result may settle this transcript row. */
  result?:
    | { connected: true; credits?: boolean; skip?: never; dismissed?: never }
    | { connected?: never; credits?: never; skip: true; dismissed?: never }
    | { connected?: never; credits?: never; skip?: never; dismissed: true };
  probe?: Probe;
  credits?: RomeCreditsView;
  failed?: boolean;
}

export function AiToolsCard({
  result,
  probe = "absent",
  credits = null,
  failed = false,
}: AiToolsCardProps) {
  const { t, i18n } = useTranslation("chat");
  const usingCredits = result?.connected === true && result.credits === true;
  const connected = !usingCredits && result?.connected === true;
  const skipped = result?.skip === true || result?.dismissed === true;
  const resolved = connected || usingCredits || skipped;
  const offerCredits = !resolved && probe === "absent" && hasUsableRomeCredits(credits);

  return (
    <div
      tabIndex={-1}
      data-chat-pending-card={!resolved && (probe === "absent" || failed) ? "" : undefined}
      className="mb-4 rounded-12 border border-border bg-surface"
    >
      <div className="p-4">
        <p className="text-ui text-foreground">
          {connected
            ? t("aiToolsCard.connectedTitle")
            : usingCredits
              ? t("aiToolsCard.credits.usingTitle")
              : offerCredits
                ? t("aiToolsCard.credits.title")
                : t("aiToolsCard.title")}
        </p>
        {!resolved && probe === "absent" ? (
          <>
            <p className="mt-1 text-aux text-muted-foreground">
              {offerCredits && credits
                ? t("aiToolsCard.credits.hint", {
                    amount: formatCreditDollars(credits.availableMicros, i18n.language),
                  })
                : t("aiToolsCard.hint")}
            </p>
            <div className="mt-4">
              {t("picker.unavailable")}
            </div>
          </>
        ) : null}
      </div>
      <div className="flex items-center justify-between gap-3 border-t border-border px-4 py-3">
        <span className="text-aux text-muted-foreground">
          {failed && !resolved
            ? t("aiToolsCard.sendFailed")
            : connected
              ? t("aiToolsCard.connected")
              : usingCredits
                ? t("aiToolsCard.credits.using")
                : skipped
                  ? t("aiToolsCard.skipped")
                  : probe === "checking"
                    ? t("aiToolsCard.checking")
                    : offerCredits
                      ? t("aiToolsCard.credits.ready")
                      : t("aiToolsCard.waiting")}
        </span>
        {failed && !resolved ? (
          <Button type="button" size="sm" disabled>
            {t("aiToolsCard.retry")}
          </Button>
        ) : offerCredits ? (
          <Button
            type="button"
            size="sm"
            disabled
          >
            {t("aiToolsCard.credits.continue")}
          </Button>
        ) : (
          !resolved &&
          probe === "absent" && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled
            >
              {t("aiToolsCard.skip")}
            </Button>
          )
        )}
      </div>
    </div>
  );
}

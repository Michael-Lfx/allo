import { useTranslation } from "react-i18next";
import { Check, ChevronDown } from "@flowy/design-system";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@flowy/design-system";
import { Button } from "@flowy/design-system";
import { cn } from "@flowy/design-system";
const REASONING_EFFORT_VALUES = ["low", "medium", "high", "xhigh"] as const;
type ReasoningEffort = typeof REASONING_EFFORT_VALUES[number];
export const REASONING_EFFORT_LABEL_KEYS: Record<ReasoningEffort, string> = {
  low: "reasoningEffort.options.fast",
  medium: "reasoningEffort.options.balanced",
  high: "reasoningEffort.options.think",
  xhigh: "reasoningEffort.options.ultrathink",
};
export const REASONING_EFFORT_OPTIONS: ReadonlyArray<{
  id: ReasoningEffort;
  labelKey: string;
}> = REASONING_EFFORT_VALUES.map((id) => ({ id, labelKey: REASONING_EFFORT_LABEL_KEYS[id] }));

export interface ReasoningEffortMenuProps {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  value?: ReasoningEffort;
  onChange?: (next: ReasoningEffort) => void;
  disabled?: boolean;
}

export function ReasoningEffortMenu({
  open,
  onOpenChange,
  value,
  onChange,
  disabled = !onChange,
}: ReasoningEffortMenuProps) {
  const { t } = useTranslation("chat");

  // An unconfirmed effort cannot be represented as a selected default.
  const selectedLabelKey =
    value ? REASONING_EFFORT_LABEL_KEYS[value] : "reasoningEffort.label";

  return (
    <DropdownMenu open={Boolean(open && !disabled && onChange)} onOpenChange={onOpenChange}>
      <DropdownMenuTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={disabled}
          className="touch-target"
          aria-label={t("reasoningEffort.label")}
          title={t("reasoningEffort.label")}
        >
          <span>{t(selectedLabelKey)}</span>
          <ChevronDown data-icon="inline-end" aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>

      <DropdownMenuContent
        side="top"
        align="end"
        className="w-44 rounded-12 border-border bg-surface p-2 shadow-10"
      >
        {REASONING_EFFORT_OPTIONS.map((option) => (
          <DropdownMenuItem
            key={option.id}
            onSelect={() => onChange?.(option.id)}
            className={cn(
              "justify-between rounded-8 px-3 py-2 text-ui",
              value === option.id ? "text-info-fg" : "text-foreground",
            )}
          >
            <span>{t(option.labelKey)}</span>
            {value === option.id && <Check className="h-4 w-4 shrink-0" aria-hidden="true" />}
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

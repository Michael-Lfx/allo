import { MessagesSquare } from "@flowy/design-system";
import { useId } from "react";
import { useTranslation } from "react-i18next";
import {
  FormRow,
  FormRowControl,
  FormRowHeading,
  FormRowIcon,
  FormRowLabel,
} from "@flowy/design-system";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@flowy/design-system";
/**
 * The Appearance row for whether this Rome's chat list offers Chat and Agent
 * with a switch, or Agent only. It is one setting for everyone on this Rome,
 * and it saves the moment it changes. Call it inside `FormRows`.
 */
export function ChatListLayoutRow({value}: {value?:"chat_and_agent"|"agent_only"}) {
  const { t } = useTranslation("settings");
  const uid = useId();
  // Only a layout the settings were read with: the default the chat list
  // falls back on when they fail to load is no stored value to show.
  return (
    <FormRow>
      <FormRowIcon>
        <MessagesSquare />
      </FormRowIcon>
      <FormRowHeading>
        <FormRowLabel htmlFor={`${uid}-layout`}>{t("appearance.chatList.title")}</FormRowLabel>
      </FormRowHeading>
      <FormRowControl>
        <Select
          value={value ?? undefined}
          disabled
        >
          <SelectTrigger id={`${uid}-layout`} aria-label={t("appearance.chatList.title")}>
            <SelectValue placeholder={t("unavailable")} />
          </SelectTrigger>
          <SelectContent position="popper" align="end">
            <SelectItem value="chat_and_agent">{t("appearance.chatList.chatAndAgent")}</SelectItem>
            <SelectItem value="agent_only">{t("appearance.chatList.agentOnly")}</SelectItem>
          </SelectContent>
        </Select>
      </FormRowControl>
    </FormRow>
  );
}

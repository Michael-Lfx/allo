import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Bot, UserRound } from "@flowy/design-system";
import {
  FormRow,
  FormRowHeading,
  FormRowLabel,
  FormRowControl,
  FormRows,
  FormRowIcon,
} from "@flowy/design-system";
import { SettingsGroup } from "./settings-group";
import { Button } from "@flowy/design-system";
import { Input } from "@flowy/design-system";

export function ProfileNames({displayName, agentName}: {displayName?:string; agentName?:string}) {
  const { t } = useTranslation("settings");
  const id = useId();
  const saved = {guardianName: displayName ?? "", agentName: agentName ?? ""};
  const canSave = false;
  const fields = [
    { key: "guardianName", label: t("names.guardian"), Icon: UserRound, max: 100 },
    { key: "agentName", label: t("names.agent"), Icon: Bot, max: 60 },
  ] as const;
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
      }}
    >
      <SettingsGroup
        title={t("names.title")}
        actions={
          <Button size="sm" type="submit" disabled={!canSave}>
            {t("names.save")}
          </Button>
        }
      >
        <FormRows>
          {fields.map(({ key, label, Icon, max }) => (
            <FormRow key={key}>
              <FormRowIcon>
                <Icon />
              </FormRowIcon>
              <FormRowHeading>
                <FormRowLabel htmlFor={id + key}>{label}</FormRowLabel>
              </FormRowHeading>
              <FormRowControl className="w-32 sm:w-52">
                <Input
                  id={id + key}
                  autoComplete="off"
                  maxLength={key === "guardianName" ? max : undefined}
                  disabled={!canSave}
                  value={saved[key]}
                  readOnly
                  title={t("unavailable")}
                />
              </FormRowControl>
            </FormRow>
          ))}
        </FormRows>
      </SettingsGroup>
    </form>
  );
}

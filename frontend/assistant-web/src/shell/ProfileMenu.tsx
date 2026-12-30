import { useTranslation } from "react-i18next";
import { NavLink } from "react-router-dom";
import { Settings } from "@flowy/design-system";

export function ProfileMenu({name}:{name:string}) {
  const {t} = useTranslation();
  return <NavLink className="account-link" to="/settings" title={t("settings:title")}>
    <span className="initial">{Array.from(name)[0]}</span>
    <span>{name}</span><Settings aria-hidden="true" size={18}/>
  </NavLink>;
}

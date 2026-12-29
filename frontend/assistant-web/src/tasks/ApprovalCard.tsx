import { Button } from "@flowy/design-system";
import { useTranslation } from "react-i18next";

export function ApprovalCard({prompt,disabled,answer}:{prompt:string;disabled:boolean;answer:(choice:"approve"|"decline")=>void}) {
  const {t}=useTranslation();
  return <div className="question-card">
    <strong>{t("approval")}</strong>
    <p>{prompt}</p>
    <Button variant="outline" disabled={disabled} onClick={()=>answer("decline")}>{t("action.decline")}</Button>
    <Button disabled={disabled} onClick={()=>answer("approve")}>{t("action.approve")}</Button>
  </div>;
}

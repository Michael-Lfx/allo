import { useTranslation } from "react-i18next";

export function QuestionCard({prompt}:{prompt:string}) {
  const {t}=useTranslation();
  return <div className="question-card"><strong>{t("question")}</strong><p>{prompt}</p></div>;
}

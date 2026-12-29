import { useTranslation } from "react-i18next";
import { ArrowUp, Button, shouldSubmitOnEnter } from "@flowy/design-system";

type Props = {text:string; edit:(s:string)=>void; send:()=>void; busy:boolean; disabled:boolean};
export function ConciergeComposer({text,edit,send,busy,disabled}:Props) {
  const {t}=useTranslation();
  const blocked=busy || disabled || !text.trim();
  return <form className="composer" onSubmit={event=>{
    event.preventDefault();
    if (!blocked) send();
  }}>
    <textarea rows={2} value={text} readOnly={busy} aria-label={t("compose")}
      placeholder={t("compose")} onChange={event=>edit(event.target.value)}
      onInput={event=>{
        const field=event.currentTarget;
        field.style.height="auto";
        field.style.height=Math.min(160,field.scrollHeight)+"px";
      }}
      onKeyDown={event=>{
        if (shouldSubmitOnEnter(event) && !event.repeat) {
          event.preventDefault();
          if (!blocked) send();
        }
      }} />
    <Button aria-label={t("send")} type="submit" disabled={blocked}><ArrowUp/></Button>
  </form>;
}

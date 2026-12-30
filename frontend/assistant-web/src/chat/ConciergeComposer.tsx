import { useTranslation } from "react-i18next";
import { useLayoutEffect, useRef } from "react";
import { ArrowUp, Button } from "@flowy/design-system";
import { useCoarsePointer } from "../hooks/use-coarse-pointer";
import { clampTextareaHeight, handleFieldKeyDown, TEXTAREA_MAX_HEIGHT } from "./composer-field";

type Props = {attached:boolean;pick?:(source:"picker"|"paste")=>void;text:string; edit:(s:string)=>void; send:()=>void; busy:boolean; disabled:boolean};
export function ConciergeComposer({text,edit,send,busy,disabled,attached,pick}:Props) {
  const {t}=useTranslation();
  const coarsePointer = useCoarsePointer();
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    if (textareaRef.current) clampTextareaHeight(textareaRef.current);
  }, [text]);
  const blocked=busy || disabled || (!text.trim() && !attached);
  return <form className="composer" onSubmit={event=>{
    event.preventDefault();
    if (!blocked) send();
  }}>
    {pick && <Button type="button" variant="ghost" aria-label={t("files.attach")} onClick={()=>pick("picker")}>＋</Button>}
    <textarea onPaste={event=>{
      if (event.clipboardData.types.includes("Files")) {
        event.preventDefault();
        pick?.("paste");
      }
    }} ref={textareaRef} rows={1}
      className="block w-full resize-none border-0 bg-transparent text-composer text-foreground placeholder:truncate placeholder:text-subtle-foreground focus:outline-none"
      style={{ minHeight: "1lh", maxHeight: TEXTAREA_MAX_HEIGHT }} value={text} readOnly={busy} aria-label={t("compose")}
      placeholder={t("compose")} onChange={event=>edit(event.target.value)}
      onKeyDown={event => handleFieldKeyDown(event, {
        enterSends: !coarsePointer,
        send: () => { if (!blocked) send(); },
      })} />
    <Button aria-label={t("send")} type="submit" disabled={blocked}><ArrowUp/></Button>
  </form>;
}

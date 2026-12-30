import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Input, Mail, ArrowRight, InputOTP, InputOTPGroup, InputOTPSlot, REGEXP_ONLY_DIGITS } from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";

export function LoginPage({app}:{app:SessionController}) {
  const {t} = useTranslation("auth");
  const [email,setEmail] = useState("");
  const [code,setCode] = useState("");
  const {challengeId,busy,error} = app.view;
  return <form className="identity-form" autoComplete="off" onSubmit={event=>{
    event.preventDefault();
    if (challengeId) {
      setCode("");
      void app.finish(code);
    } else void app.begin(email);
  }}>
    <h1>{t("login.title")}</h1>
    {challengeId ? <>
      <label htmlFor="otp">{t("login.code")}</label>
      <InputOTP id="otp" type="password" autoComplete="off" inputMode="numeric" maxLength={6}
        pattern={REGEXP_ONLY_DIGITS} value={code} onChange={setCode} disabled={busy}>
        <InputOTPGroup>{Array.from({length:6},(_,index)=>
          <InputOTPSlot key={index} index={index} size="sm" masked />)}</InputOTPGroup>
      </InputOTP>
      <Button type="button" variant="ghost" disabled={busy} onClick={()=>{
        setCode(""); app.resetChallenge();
      }}>{t("login.change")}</Button>
    </> : <>
      <label htmlFor="email">{t("login.email")}</label>
      <Input id="email" required type="email" value={email} disabled={busy} autoComplete="off"
        placeholder="name@example.com" onChange={event=>setEmail(event.currentTarget.value)} />
    </>}
    {error && <p role="alert">{t(error==="invalid"?"login.invalid":"login.errorFallback")}</p>}
    <Button type="submit" disabled={busy || (challengeId ? code.length!==6 : !email.trim())}>
      {challengeId ? <ArrowRight /> : <Mail />}
      {t(busy ? "login.signingIn" : challengeId ? "login.submit" : "login.send")}
    </Button>
  </form>;
}

import {useTranslation} from "react-i18next";

const reasons:Record<string,string>={
  STALE_REVISION:"staleRevision",STALE_WAIT:"staleWait",INVALID_INPUT:"invalidRequest",
  FORBIDDEN:"pa.feature.denied",UNSUPPORTED:"unsupportedRequest",UNAVAILABLE:"unavailable",
};
export function ProviderFailureCard({code}:{code:string}) {
  const {t}=useTranslation();
  const key=Object.hasOwn(reasons,code)?reasons[code]:undefined;
  return key?<span> · {t(key)}</span>:null;
}

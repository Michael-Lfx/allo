import { ProviderFailureCard } from "./ProviderFailureCard";

// Only a structured E code may annotate the corresponding input.
export function ErrorEventView({code}:{code:string}) {
  if (code==="INPUT_CONFLICT" || code==="UNCONFIRMED") return null;
  return <ProviderFailureCard code={code}/>;
}

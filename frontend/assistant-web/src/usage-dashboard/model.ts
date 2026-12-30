import {createContext} from "react";
import type {SessionController} from "../assistant-api/session";

export type Usage=NonNullable<SessionController["view"]["usage"]>;
export type Period="month"|"days14"|"all";
type Amounts=Pick<Usage,"spent"|"inputTokens"|"outputTokens"|"cachedTokens">;

// Presentation input only. The transport supplies period totals, not daily series or attribution.
export type Details={
  totals:Amounts;
  complete:boolean;
  keys:string[];
  spent:Record<string,string|null>;
  tokens:Record<string,string|null>;
  sources:(Amounts & {source:"cloud"|"other"})[];
  tasks:{taskId:string|null;spent:string|null}[];
};
export const DetailContext=createContext<{epoch:string;periods:Partial<Record<Period,Details>>}|null>(null);
export const full=(m?:Usage["spent"])=>m?.state==="complete"?m.value:null;

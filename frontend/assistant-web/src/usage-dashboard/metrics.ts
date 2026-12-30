// Presentation only. Never total calls, infer charges or allocate shared work here.
const valid=(s:string|null):s is string=>s!==null && /^(0|[1-9][0-9]*)$/.test(s);
export function percent(n:bigint,d:bigint) {
  if (d<=0n || n<0n || n>d) return null;
  const value=(n*10000n+d/2n)/d;
  return String(Number(value)/100)+"%";
}
export function figures(prompt:string|null,output:string|null,cached:string|null) {
  const p=valid(prompt)?BigInt(prompt):null;
  const c=valid(cached) && p!==null && BigInt(cached)<=p?BigInt(cached):null;
  return {
    input:p!==null && c!==null?String(p-c):null,
    output:valid(output)?output:null,cached:c===null?null:String(c),
    tokens:p!==null && valid(output)?String(p+BigInt(output)):null,
    hit:p!==null && c!==null?percent(c,p):null,
  };
}
export function localDay(instant:string|null,zone:string|null) {
  if (!instant || !zone) return null;
  try {
    const parts=new Intl.DateTimeFormat("en-CA",{timeZone:zone,year:"numeric",month:"2-digit",day:"2-digit"})
      .formatToParts(new Date(instant));
    return ["year","month","day"].map(kind=>parts.find(p=>p.type===kind)?.value).join("-");
  } catch {return null;}
}
export function series(keys:string[],amounts:Record<string,string|null>,today:string|null) {
  return keys.map(key=>{
    const raw=amounts[key]??null;
    const exact=valid(raw)?raw:null;
    const y=exact===null?null:Number(exact);
    return {key,exact,today:key===today && exact!==null,y:Number.isFinite(y)?y:null};
  });
}
export function shares(amounts:(string|null)[],complete:boolean) {
  if (!complete || amounts.length<2 || !amounts.every(valid)) return null;
  const sum=amounts.reduce((a,b)=>a+BigInt(b),0n);
  return sum?amounts.map(n=>percent(BigInt(n),sum)!):null;
}

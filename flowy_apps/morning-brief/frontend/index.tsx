import { createRoot } from "react-dom/client";
import { MorningBriefApp, type MorningBriefProps } from "./App";
export { MorningBriefApp, type MorningBriefProps };
export type { BriefCommand, BriefPort, Source } from "./morning-brief-api";

export function mountMorningBrief(element: HTMLElement, props: MorningBriefProps) {
  const root = createRoot(element);
  root.render(<MorningBriefApp {...props} />);
  return () => root.unmount();
}

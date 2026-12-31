import type { ReactNode, RefObject } from "react";

export const TITLEBAR_SLOT = "desktopTitlebar";

export function RomeAppHost(_props: {
  appId: string;
  src?: string | null;
  title?: string;
  className?: string;
  iframeRef?: RefObject<HTMLIFrameElement | null>;
  onFrameLoad?: () => void;
  onMessage?: (event: MessageEvent) => void;
  fallback?: ReactNode;
  [key: string]: unknown;
}) {
  return null;
}

export function VisitorChatPage(_props: {
  appId: string;
  onClose?: () => void;
  [key: string]: unknown;
}) {
  return null;
}

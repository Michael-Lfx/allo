import type { ReactNode } from "react";
import { cn } from "@flowy/design-system";

// Failed history reads retain the PA alert role and explicit retry.
export function ChatNotice({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <p
      role="alert"
      data-provider-outage
      className={cn(
        "mb-4 w-full self-stretch text-center text-aux text-muted-foreground",
        className,
      )}
    >
      {children}
    </p>
  );
}

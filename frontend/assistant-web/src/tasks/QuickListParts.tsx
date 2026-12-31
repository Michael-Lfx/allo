import type { ButtonHTMLAttributes, ReactNode } from "react";
import { ArrowRight, Skeleton } from "@flowy/design-system";

/** The one line a layer's list shows with nothing to list. */
export function QuickListNote({ children }: { children: ReactNode }) {
  return <p role="status" className="px-3 py-4 text-ui text-muted-foreground">{children}</p>;
}

export function QuickListSkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-3 px-3 py-4">
      {[0, 1, 2].map((row) => (
        <Skeleton key={row} className="h-8 w-full" />
      ))}
    </div>
  );
}

const FOOT =
  "touch-row flex h-10 shrink-0 cursor-pointer items-center justify-between border-t border-border-subtle px-3 text-ui text-muted-foreground outline-none outline-1 -outline-offset-1 outline-transparent transition-colors hover:bg-surface-hover hover:text-foreground focus-visible:outline-solid focus-visible:outline-ring/50";

/** The layer's way to the whole list. */
export function LayerFooter({
  children,
  onClick,
  ...rest
}: { children: ReactNode; onClick: () => void } & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "type" | "onClick" | "children">) {
  return (
    <button type="button" data-quick-tasks-all onClick={onClick} className={FOOT} {...rest}>
      {children}
      <ArrowRight aria-hidden className="size-3.5" />
    </button>
  );
}

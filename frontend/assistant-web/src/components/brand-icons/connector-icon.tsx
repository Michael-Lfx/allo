import { type ReactNode, useState } from "react";
import { Link2 } from "@flowy/design-system";
import { GithubIcon } from "./github-icon";
import { GoogleIcon } from "./google-icon";
import { SlackIcon } from "./slack-icon";
import { cn } from "@flowy/design-system";

/**
 * A service's mark: the PNG this instance serves for it, the dark one in dark
 * mode where it has one. With no URL, or when the file does not load, it shows
 * `fallback`, else a neutral tile with the label's initial, the same size.
 */
export function ServiceMark({
  iconUrl,
  iconDarkUrl,
  label,
  fallback,
  className,
}: {
  iconUrl: string | null | undefined;
  iconDarkUrl?: string;
  label?: string;
  fallback?: ReactNode;
  className?: string;
}) {
  // The URL that failed, so a new one is tried again.
  const [failed, setFailed] = useState<string | null>(null);
  if (!iconUrl || !/^data:image\/(?:png|webp);base64,[a-z0-9+/=]+$/i.test(iconUrl) || failed === iconUrl) {
    return (
      fallback ?? (
        <div
          className={cn(
            "flex h-9 w-9 shrink-0 items-center justify-center rounded-8 border border-border bg-surface text-ui font-medium text-muted-foreground",
            className,
          )}
          aria-hidden
        >
          {label?.trim().charAt(0).toUpperCase()}
        </div>
      )
    );
  }
  const image = (src: string, mode: string) => (
    <img
      src={src}
      alt=""
      aria-hidden
      draggable={false}
      className={cn("h-9 w-9 shrink-0 select-none", mode, className)}
      onError={() => setFailed(iconUrl)}
    />
  );
  if (!iconDarkUrl || !/^data:image\/(?:png|webp);base64,[a-z0-9+/=]+$/i.test(iconDarkUrl)) return image(iconUrl, "");
  // Both are in the page and CSS shows the one for the mode, so a dark
  // region of a light page shows the dark mark too.
  return (
    <>
      {image(iconUrl, "dark:hidden")}
      {image(iconDarkUrl, "hidden dark:block")}
    </>
  );
}

/** The mark of a service added by its address, which has no logo Rome knows. */
export function LinkMark({ className }: { className?: string }) {
  return (
    <div
      className={cn(
        "flex h-9 w-9 shrink-0 items-center justify-center rounded-8 border border-border bg-surface text-muted-foreground",
        className,
      )}
      aria-hidden
    >
      <Link2 className="size-4" />
    </div>
  );
}

/**
 * The mark of a service the Concierge lists. Its entry carries the mark's
 * URLs; a card stored before they existed carries only the mark's id
 * (`brand:<connection kind>` or `glyph:<id>`), whose URLs this build knows.
 */
export function ConnectorIcon({
  icon,
  fallback: placeholder,
  iconUrl,
  iconDarkUrl,
  label,
  className,
}: {
  fallback?: ReactNode;
  icon?: string | null;
  iconUrl?: string | null;
  iconDarkUrl?: string;
  label: string;
  className?: string;
}) {
  const Mark = icon === "brand:github" ? GithubIcon
    : icon === "brand:slack" ? SlackIcon
    : icon === "brand:google" ? GoogleIcon : null;
  const fallback = Mark ? <Mark className={cn("h-9 w-9 shrink-0", className)} /> : undefined;
  return <ServiceMark iconUrl={iconUrl} iconDarkUrl={iconDarkUrl} fallback={fallback} label={label} className={className} />;
}

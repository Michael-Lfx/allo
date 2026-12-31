import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import {
  Avatar,
  AvatarFallback,
  UserRound,
  Settings,
  LogOut,
  DropdownMenu,
  DropdownMenuTrigger,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  TooltipProvider,
} from "@flowy/design-system";
import type { SessionController } from "../assistant-api/session";

export function ProfileMenu({ app, labelled }: { app: SessionController; labelled: boolean }) {
  const { t } = useTranslation("common");
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const title = app.view.session?.profile?.displayName;
  const subtitle = app.view.session?.profile?.plan;
  const initial = Array.from(title ?? "")[0];
  const signingOut = app.view.busy;
  const signOut = () => app.logout();
  const avatar = (
    <Avatar>
      <AvatarFallback className="bg-primary/15 text-primary-text">
        {initial || <UserRound className="size-4" aria-hidden />}
      </AvatarFallback>
    </Avatar>
  );
  const trigger = labelled ? (
    <button
      data-profile-trigger
      type="button"
      aria-label={t("profile.menuLabel")}
      className="flex min-h-[var(--control-min-h)] min-w-0 flex-1 items-center gap-2 rounded-full pr-1 pl-0 text-left outline-1 outline-offset-0 outline-transparent transition-colors hover:bg-surface-hover focus-visible:outline-solid focus-visible:outline-ring/50 data-[state=open]:bg-surface-hover"
    >
      {avatar}
      <span className="flex min-w-0 flex-col">
        {title ? <span className="truncate text-ui text-foreground">{title}</span> : null}
        <span className="truncate text-aux text-muted-foreground">{subtitle}</span>
      </span>
    </button>
  ) : (
    <button
      data-profile-trigger
      type="button"
      aria-label={t("profile.menuLabel")}
      title={title ?? t("profile.menuLabel")}
      className="rounded-full outline-1 outline-offset-0 outline-transparent transition hover:opacity-80 focus-visible:outline-solid focus-visible:outline-ring/50 flex min-h-[var(--control-min-h)] min-w-[var(--control-min-h)] items-center justify-center"
    >
      {avatar}
    </button>
  );
  return (
    <TooltipProvider delayDuration={150}>
      <DropdownMenu open={open} onOpenChange={setOpen}>
        <DropdownMenuTrigger asChild>{trigger}</DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="start" className="w-56">
          {/* The wide trigger already shows the name. */}
          {(title || subtitle) && (!labelled || subtitle) ? (
            <>
              <DropdownMenuLabel className="flex flex-col gap-1">
                <span className="truncate text-ui text-foreground">{title}</span>
                {subtitle ? <span className="truncate text-aux">{subtitle}</span> : null}
              </DropdownMenuLabel>
              <DropdownMenuSeparator />
            </>
          ) : null}
          <DropdownMenuItem onSelect={() => navigate("/settings")}>
            <Settings aria-hidden />
            {t("nav.settings")}
          </DropdownMenuItem>
          <DropdownMenuItem
            variant="destructive"
            disabled={signingOut}
            onSelect={(event) => {
              // Keep the menu open while the logout request is in flight so the
              // disabled state is visible and a double-click can't fire twice.
              event.preventDefault();
              void signOut();
            }}
          >
            <LogOut aria-hidden />
            {t("profile.signOut")}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </TooltipProvider>
  );
}

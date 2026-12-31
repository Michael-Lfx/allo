import { Check } from "@flowy/design-system";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router-dom";
import { Spinner } from "@flowy/design-system";
import { ConnectorIcon } from "../../components/brand-icons/connector-icon";
import { Button } from "@flowy/design-system";

import { useBackendStubs, type ConnectionSummary } from "../../backend-stubs";

const SETTINGS_CONNECTIONS_PATH = "/settings/connections";
type Phase =
  | { kind: "idle" }
  | { kind: "connecting" }
  /** `note`: a step after connecting that failed, such as adding the bot to a server. */
  | { kind: "connected"; note?: string }
  /** The browser would not open a tab, so nothing was started. */
  | { kind: "blocked" }
  | { kind: "failed"; reason: string | null };


function connectionPhase(row?: ConnectionSummary): Phase {
  return row?.status === "expired" ? { kind: "failed", reason: null } : { kind: "idle" };
}

interface Snapshot {
  backend: ReturnType<typeof useBackendStubs>;
  service: string;
  row?: ConnectionSummary;
}

export function ConnectCard({
  service,
  label,
  icon,
  iconUrl,
  iconDarkUrl,
}: {
  service: string;
  label: string;
  icon?: string | null;
  /** The mark's URLs; a card stored before they existed has none. */
  iconUrl?: string | null;
  iconDarkUrl?: string;
}) {
  const { t } = useTranslation("chat");

  const backend = useBackendStubs();
  const [snapshot, setSnapshot] = useState<Snapshot>();
  useEffect(() => {
    let cancelled = false;
    setSnapshot(undefined);
    void backend.listConnections().then((result) => {
      if (cancelled) return;
      const row = result.ok ? result.data.find((item) => item.serviceId === service) : undefined;
      setSnapshot({ backend, service, row });
    }).catch(() => {
      if (!cancelled) setSnapshot({ backend, service });
    });
    return () => {
      cancelled = true;
    };
  }, [backend, service]);

  const current = snapshot?.backend === backend && snapshot.service === service ? snapshot : undefined;
  const checking = !current;
  const row = current?.row;
  const phase = connectionPhase(row);
  const workingNow = row?.status === "connected";
  const connected = phase.kind === "connected" || (phase.kind === "idle" && workingNow);
  const again = row?.status === "expired";
  const settingsOnly = !!row;
  const unavailable = !checking && !row ? t("concierge.connect.unavailable") : null;

  return (
    <div className="flex w-full max-w-md items-center gap-3 rounded-16 border border-border bg-surface px-3 py-2">
      <ConnectorIcon icon={icon} iconUrl={iconUrl} iconDarkUrl={iconDarkUrl} label={label} />
      <div className="flex min-w-0 flex-1 flex-col">
        <span className="truncate text-ui text-foreground">{label}</span>
        {unavailable ? (
          <span className="text-aux text-muted-foreground">{unavailable}</span>
        ) : phase.kind === "blocked" ? (
          <span className="text-aux text-destructive">{t("concierge.connect.blocked")}</span>
        ) : phase.kind === "failed" ? (
          <span className="text-aux text-destructive">
            {phase.reason ?? t("concierge.connect.notConnected")}
          </span>
        ) : phase.kind === "connected" && phase.note ? (
          <span className="text-aux text-destructive">{phase.note}</span>
        ) : again && !connected && row?.accountLabel ? (
          <span className="truncate text-aux text-muted-foreground">{row.accountLabel}</span>
        ) : null}
        {service === "shopify" && !connected && !checking ? (
          <span className="text-aux text-muted-foreground">
            {t("settings:connections.oauth.shopify.inReview")}
          </span>
        ) : null}
      </div>
      {connected ? (
        <span className="flex h-[var(--control-h-sm)] shrink-0 items-center gap-1 text-ui text-muted-foreground">
          <Check className="size-4" aria-hidden />
          {t("concierge.connect.connected")}
        </span>
      ) : unavailable || phase.kind === "blocked" || settingsOnly ? (
        <Button asChild variant="ghost" size="sm" className="shrink-0">
          <Link to={SETTINGS_CONNECTIONS_PATH}>{t("concierge.connect.settings")}</Link>
        </Button>
      ) : phase.kind === "connecting" ? (
        <span className="flex h-[var(--control-h-sm)] shrink-0 items-center gap-2 text-ui text-muted-foreground">
          <Spinner size="sm" />
          {t("concierge.connect.connecting")}
        </span>
      ) : checking ? (
        <span className="flex h-[var(--control-h-sm)] shrink-0 items-center text-muted-foreground">
          <Spinner size="sm" />
        </span>
      ) : (
        <Button size="sm" className="shrink-0" disabled>
          {phase.kind === "failed" ? t("concierge.connect.retry") : t("concierge.connect.action")}
        </Button>
      )}
    </div>
  );
}

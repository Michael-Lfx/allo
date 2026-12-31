import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link, useMatch } from "react-router-dom";
import { Button, Input, LayoutGrid } from "@flowy/design-system";
import { useBackendStubs, type ConnectionSummary } from "../backend-stubs";
import { GithubIcon } from "../components/brand-icons/github-icon";
import { SlackIcon } from "../components/brand-icons/slack-icon";

const directory = "/settings/connections";
const reference = [
  { serviceId: "github", name: "GitHub", category: "development" },
  { serviceId: "slack", name: "Slack", category: "messaging" },
];

function ServiceIcon({ id }: { id: string }) {
  const Icon = id === "github" ? GithubIcon : id === "slack" ? SlackIcon : LayoutGrid;
  return <Icon className="size-6 shrink-0" aria-hidden />;
}

export function ConnectionsPaBridge() {
  const { t } = useTranslation("apps", { keyPrefix: "services" });
  const backend = useBackendStubs();
  const id = useMatch("/settings/connections/:serviceId")?.params.serviceId;
  const [rows, setRows] = useState<readonly ConnectionSummary[] | null>();
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState("");
  useEffect(() => {
    let current = true;
    setRows(undefined);
    void backend
      .listConnections()
      .then((result) => {
        if (current) setRows(result.ok ? result.data : null);
      })
      .catch(() => {
        if (current) setRows(null);
      });
    return () => {
      current = false;
    };
  }, [backend]);
  const services = rows ?? (rows === null ? reference : []);
  const service = services.find((item) => item.serviceId === id);
  const account = rows?.find((item) => item.serviceId === id);
  const filtered = services.filter(
    (item) =>
      (!category || item.category === category) &&
      item.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  );
  const status =
    rows === undefined ? (
      <p role="status">{t("loading")}</p>
    ) : rows === null ? (
      <p role="status" data-connections-unavailable className="text-muted-foreground">
        {t("unavailable")}
      </p>
    ) : null;
  if (id)
    return (
      <div data-service-detail className="space-y-5 text-ui">
        <Link to={directory} replace className="inline-block py-1 text-muted-foreground">
          ← {t("back")}
        </Link>
        {service ? (
          <>
            <h3 className="flex items-center gap-3 text-section">
              <ServiceIcon id={id} />
              {service.name}
            </h3>
            <div className="space-y-3 rounded-12 border border-border p-4">
              <h4 className="font-medium">{t("account")}</h4>
              {account?.accountLabel && <p className="wrap-anywhere">{account.accountLabel}</p>}
              <p>{t(account?.status ?? "unknown")}</p>
              <Button data-connect disabled>
                {t(
                  account?.status === "connected"
                    ? "disconnect"
                    : account?.status === "expired"
                      ? "reconnect"
                      : "connect",
                )}
              </Button>
              <p className="text-aux text-muted-foreground">{t("disabled")}</p>
            </div>
            <details className="rounded-12 border border-border p-4">
              <summary className="cursor-pointer font-medium">{t("access")}</summary>
              <p className="mt-2 text-muted-foreground">{t("permissions")}</p>
            </details>
            <section className="space-y-2">
              <h4 className="font-medium">{t("rules")}</h4>
              <p className="text-muted-foreground">{t("ruleHint")}</p>
            </section>
          </>
        ) : (
          <p role="status">{t(rows === undefined ? "loading" : "missing")}</p>
        )}
      </div>
    );
  return (
    <div data-connections className="space-y-4 text-ui">
      <div className="flex flex-wrap gap-2">
        <Input
          type="search"
          className="min-w-0 flex-1"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("search")}
          aria-label={t("search")}
        />
        <select
          className="max-w-full rounded-8 border border-border bg-surface p-2"
          value={category}
          aria-label={t("all")}
          onChange={(e) => setCategory(e.target.value)}
        >
          <option value="">{t("all")}</option>
          {[...new Set(services.map((row) => row.category))].map((value) => (
            <option key={value} value={value}>
              {value === "development" || value === "messaging" ? t(value) : value}
            </option>
          ))}
        </select>
      </div>
      {status}
      <div className="grid gap-2 sm:grid-cols-2">
        {filtered.map((row) => (
          <Link
            key={row.serviceId}
            data-service={row.serviceId}
            replace
            to={directory + "/" + encodeURIComponent(row.serviceId)}
            className="flex min-h-16 min-w-0 items-center gap-3 rounded-12 border border-border bg-surface p-3 hover:bg-accent"
          >
            <ServiceIcon id={row.serviceId} />
            <span className="min-w-0">
              <strong className="block truncate">{row.name}</strong>
              <span className="text-aux text-muted-foreground">
                {t("status" in row ? (row.status as ConnectionSummary["status"]) : "unknown")}
              </span>
            </span>
          </Link>
        ))}
      </div>
      {rows !== undefined && !filtered.length && <p>{t("empty")}</p>}
    </div>
  );
}

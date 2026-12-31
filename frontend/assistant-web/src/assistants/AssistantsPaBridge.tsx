import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Input, SegmentedControl } from "@flowy/design-system";
import { useBackendStubs, type AssistantSummary, type SlashSkillSummary } from "../backend-stubs";
import { PageShell, PageBody, PageHeader } from "../shell/PageShell";

type Category = "builtin" | "custom" | "skills";

export function AssistantsPaBridge() {
  const { t } = useTranslation("settings", { keyPrefix: "directory" });
  const backend = useBackendStubs();
  const [category, setCategory] = useState<Category>("builtin");
  const [query, setQuery] = useState("");
  const [assistants, setAssistants] = useState<readonly AssistantSummary[] | null>();
  const [skills, setSkills] = useState<readonly SlashSkillSummary[] | null>();
  useEffect(() => {
    let live = true;
    setAssistants(undefined);
    setSkills(undefined);
    void backend
      .listAssistants()
      .then((r) => {
        if (live) setAssistants(r.ok ? r.data : null);
      })
      .catch(() => {
        if (live) setAssistants(null);
      });
    void backend
      .listSlashSkills()
      .then((r) => {
        if (live) setSkills(r.ok ? r.data : null);
      })
      .catch(() => {
        if (live) setSkills(null);
      });
    return () => {
      live = false;
    };
  }, [backend]);
  const rows =
    category === "skills"
      ? skills
      : assistants?.filter((row) => row.builtin === (category === "builtin")) ?? assistants;
  const filtered = rows?.filter((row) =>
    ("name" in row
      ? [row.name, row.summary, ...row.skills]
      : [row.title, row.command, row.description, row.group]
    ).some((text) => text.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())),
  );
  return (
    <PageShell>
      <PageBody>
        <PageHeader title={t("title")} />
        <div data-directory className="space-y-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="max-w-full overflow-x-auto">
              <SegmentedControl<Category>
                aria-label={t("title")}
                value={category}
                onValueChange={setCategory}
                options={(["builtin", "custom", "skills"] as const).map((value) => ({
                  value,
                  label: t(value),
                }))}
              />
            </div>
            <Input
              type="search"
              className="max-w-xs"
              aria-label={t("search")}
              placeholder={t("search")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          {rows === undefined ? (
            <progress aria-label={t("title")} />
          ) : rows === null ? (
            category === "skills" ? (
              <p data-skills-unavailable>{t("noSkills")}</p>
            ) : (
              <p data-assistants-unavailable>{t("noAssistants")}</p>
            )
          ) : !filtered?.length ? (
            <p>{t("empty")}</p>
          ) : (
            <div className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
              {filtered.map((row) =>
                "name" in row ? (
                  <article
                    key={row.assistantId}
                    className="space-y-3 rounded-12 border border-border p-4 wrap-anywhere"
                  >
                    <h2 className="text-section">{row.name}</h2>
                    <p>{row.summary}</p>
                    <details>
                      <summary>{t("skills")}</summary>
                      <ul>
                        {row.skills.map((id) => (
                          <li key={id}>{skills?.find((s) => s.id === id)?.title ?? id}</li>
                        ))}
                      </ul>
                      <p className="text-aux text-muted-foreground">{t("locked")}</p>
                    </details>
                  </article>
                ) : (
                  <article
                    key={row.id}
                    className="space-y-2 rounded-12 border border-border p-4 wrap-anywhere"
                  >
                    <code>{row.command}</code>
                    <h2 className="text-section">{row.title}</h2>
                    <p>{row.description}</p>
                    <small>{row.group}</small>
                  </article>
                ),
              )}
            </div>
          )}
        </div>
      </PageBody>
    </PageShell>
  );
}

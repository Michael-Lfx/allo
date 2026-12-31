import { forwardRef, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { filterAgentCatalog } from "./agent-catalog-filter";
export interface AgentCatalogEntry { name: string; localName?: string; description: string }
export interface AgentCatalogGroup {
  ownerId: string;
  label: string;
  description: string;
  iconUrl: string | null;
  agents: AgentCatalogEntry[];
}
export interface AgentMention {
  appId: string;
  appLabel: string;
  agentName: string;
  iconUrl: string | null;
}
import {
  AppGroupedPickerMenu,
  type AppGroupedPickerMenuHandle,
  type PickerGroup,
} from "./AppGroupedPickerMenu";

export type AgentMentionMenuHandle = AppGroupedPickerMenuHandle;

export interface AgentMentionMenuProps {
  localGroups?: AgentCatalogGroup[];
  listChatAgents?: () => Promise<AgentCatalogGroup[]>;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  // Filter string (the text the user typed after `@` in the textarea).
  query: string;
  onSelect: (mention: AgentMention) => void;
  // Rendered as the popover anchor — typically a wrapper around the textarea.
  anchor: React.ReactNode;
}

function toPickerGroups(
  groups: AgentCatalogGroup[],
  fallbackDescription: (count: number) => string,
): Array<PickerGroup<AgentCatalogEntry>> {
  return groups.map((group) => ({
    ownerId: group.ownerId,
    label: group.label,
    description: group.description || fallbackDescription(group.agents.length),
    iconUrl: group.iconUrl,
    items: group.agents,
  }));
}

/**
 * Autocomplete for `@<app>/<agent>` mentions: an AppGroupedPickerMenu adapter
 * over `GET /api/chat/agents` (already grouped + ordered by the server).
 * Selecting emits an AgentMention for the composer chip.
 */
export const AgentMentionMenu = forwardRef<AgentMentionMenuHandle, AgentMentionMenuProps>(
  function AgentMentionMenu({ open, onOpenChange, query, onSelect, anchor, listChatAgents, localGroups }, ref) {
    const { t } = useTranslation("chat");
    const [groups, setGroups] = useState<AgentCatalogGroup[] | null>(null);
    const [error, setError] = useState<string | null>(null);

    // Fetch on open, but only cache success: a failed load leaves `groups`
    // null so the next open retries instead of pinning a false-empty catalog.
    useEffect(() => {
      if (!open || groups !== null) return;
      if (!listChatAgents) return;
      let cancelled = false;
      listChatAgents()
        .then((data) => {
          if (cancelled) return;
          setGroups(data);
          setError(null);
        })
        .catch(() => {
          if (cancelled) return;
          setError(t("agentMention.loadFailed"));
        });
      return () => {
        cancelled = true;
      };
    }, [open, groups, t, listChatAgents]);

    const filtered = useMemo(
      () =>
        toPickerGroups(filterAgentCatalog(localGroups ?? groups ?? [], query), (count) =>
          t(localGroups ? "picker.entries" : "agentMention.agentCount", { count }),
        ),
      [localGroups, groups, query, t],
    );

    return (
      <AppGroupedPickerMenu<AgentCatalogEntry>
        ref={ref}
        open={open}
        onOpenChange={onOpenChange}
        query={query}
        anchor={anchor}
        title={t(localGroups ? "picker.title" : "agentMention.menuTitle")}
        loading={!!listChatAgents && groups === null}
        loadingText={t("agentMention.loading")}
        acceptSingle={!!localGroups}
        error={localGroups || listChatAgents ? error : t("picker.noAssistants")}
        emptyText={
          localGroups ? t("picker.empty") : (groups ?? []).length === 0 ? t("agentMention.empty") : t("agentMention.noMatch")
        }
        pickGroupText={t(localGroups ? "picker.title" : "agentMention.pickApp")}
        groups={filtered}
        getItemKey={(agent) => agent.name}
        renderItemLabel={(agent) => agent.localName ?? agent.name}
        getItemDescription={(agent) => agent.description}
        onSelect={(group, agent) =>
          onSelect({
            appId: group.ownerId,
            appLabel: group.label,
            agentName: agent.name,
            iconUrl: group.iconUrl,
          })
        }
      />
    );
  },
);

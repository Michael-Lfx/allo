import {useTranslation} from "react-i18next";
import {useQuery} from "@tanstack/react-query";
import {useBackendStubs} from "../backend-stubs";

// PA catalog records are summaries, not installation manifests or executable URLs.
export function useAppDirectory(){
  const {t}=useTranslation("apps");
  const backend=useBackendStubs();
  const query=useQuery({queryKey:["apps","directory"],queryFn:()=>backend.listApps(),retry:false});
  const brief={appId:"morning-brief", name:t("brief"), summary:t("summary")};
  const external=query.data?.ok ? query.data.data.filter(row=>row.appId!==brief.appId) : [];
  return {brief,external,loading:query.isPending,unavailable:!query.isPending&&!query.data?.ok};
}

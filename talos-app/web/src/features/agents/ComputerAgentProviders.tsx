import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentProviderLogo, agentProviderAvailable, agentProviderOptions } from "./AgentProviderLogo";
import { useAgentProviders } from "./queries";

export function ComputerAgentProviders({ nodeId, online }: { nodeId: string; online: boolean }) {
  const { t } = useTranslation("agents");
  const catalog = useAgentProviders(nodeId, online);
  return <section className="mt-5 space-y-2" aria-label={t("providers")}>
    <h3 className="text-xs font-medium text-muted">{t("providers")}</h3>
    <div className="space-y-1 rounded-xl border border-border px-3 py-2">
      {agentProviderOptions.map(provider => <div aria-disabled={provider.reserved || undefined} className={`flex min-h-9 items-center gap-3 text-xs ${provider.reserved ? "text-muted opacity-40" : ""}`} key={provider.kind}><AgentProviderLogo provider={provider.kind} /><span className="flex-1">{provider.name}</span>{!provider.reserved ? <span className="text-muted">{t(!online ? "offline" : catalog.isPending ? "loading" : agentProviderAvailable(provider.kind, catalog.data) ? "available" : "unavailable")}</span> : null}</div>)}
    </div>
    {catalog.error ? <p className="text-xs text-danger" role="alert">{userVisibleErrorMessage(catalog.error, t("providersFailed"))}</p> : null}
  </section>;
}

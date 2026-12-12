import { useTranslation } from "react-i18next";
import { AgentProviderLogo, agentProviderOptions } from "./AgentProviderLogo";
import { useAgentProviders } from "./queries";

export function ComputerAgentProviders({ nodeId, online }: { nodeId: string; online: boolean }) {
  const { t } = useTranslation("agents");
  const providers = useAgentProviders(nodeId, online);
  return <section className="mt-5 space-y-2" aria-label={t("providers")}>
    <h3 className="text-xs font-medium text-muted">{t("providers")}</h3>
    <div className="space-y-1 rounded-xl border border-border px-3 py-2">
      {agentProviderOptions.map(provider => {
        const available = online && providers.isSuccess && providers.data.data.some(item => item.providerKind === provider.kind && item.available);
        return <div aria-disabled={!available || undefined} className={`flex min-h-9 items-center gap-3 text-xs ${!available ? "text-muted opacity-40" : ""}`} key={provider.kind}><AgentProviderLogo provider={provider.kind} /><span className="flex-1">{provider.name}</span>{available || !online ? <span className="text-muted">{t(online ? "available" : "offline")}</span> : null}</div>;
      })}
    </div>
  </section>;
}

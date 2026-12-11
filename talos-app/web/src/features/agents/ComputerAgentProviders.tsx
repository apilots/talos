import { useTranslation } from "react-i18next";
import { AgentProviderLogo, agentProviderOptions } from "./AgentProviderLogo";

export function ComputerAgentProviders({ online }: { online: boolean }) {
  const { t } = useTranslation("agents");
  return <section className="mt-5 space-y-2" aria-label={t("providers")}>
    <h3 className="text-xs font-medium text-muted">{t("providers")}</h3>
    <div className="space-y-1 rounded-xl border border-border px-3 py-2">
      {agentProviderOptions.map(provider => <div aria-disabled={provider.reserved || undefined} className={`flex min-h-9 items-center gap-3 text-xs ${provider.reserved ? "text-muted opacity-40" : ""}`} key={provider.kind}><AgentProviderLogo provider={provider.kind} /><span className="flex-1">{provider.name}</span>{!provider.reserved ? <span className="text-muted">{t(online ? "available" : "offline")}</span> : null}</div>)}
    </div>
  </section>;
}

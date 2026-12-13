import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { Select } from "@/shared/ui/Select";
import { AgentProviderLogo, agentProviderOptions, type AgentProviderBrand } from "./AgentProviderLogo";

interface Props {
  value: AgentProviderBrand;
  onChange: (kind: AgentProviderBrand) => void;
  providers?: AppProtocol.AgentProviderAvailability[];
  disabled?: boolean;
}

export function AgentProviderSelect({ value, onChange, providers, disabled }: Props) {
  const { t } = useTranslation("agents");
  return <Select aria-label={t("provider")} disabled={disabled} value={value}
    onValueChange={kind => onChange(kind as AgentProviderBrand)}
    options={agentProviderOptions.map(item => ({
      value: item.kind, label: item.name, icon: <AgentProviderLogo provider={item.kind} />,
      disabled: !providers?.some(p => p.providerKind === item.kind && p.available),
    }))} />;
}

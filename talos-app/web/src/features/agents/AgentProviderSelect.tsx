import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { Select } from "@/shared/ui/Select";
import { AgentProviderLogo, agentProviderOptions, type AgentProviderBrand } from "./AgentProviderLogo";

interface Props {
  value: AgentProviderBrand;
  onChange: (kind: AgentProviderBrand) => void;
  providers?: AppProtocol.AgentProviderAvailability[];
  disabled?: boolean;
  availableOnly?: boolean;
  allowUnavailable?: boolean;
  className?: string;
}

export function AgentProviderSelect({ value, onChange, providers, disabled, availableOnly, allowUnavailable, className }: Props) {
  const { t } = useTranslation("agents");
  return <Select aria-label={t("provider")} disabled={disabled} value={value} className={className}
    onValueChange={kind => onChange(kind as AgentProviderBrand)}
    options={agentProviderOptions.filter(item => !availableOnly || item.kind === value ||
      providers?.some(p => p.providerKind === item.kind && p.available)).map(item => ({
      value: item.kind, label: item.name, icon: <AgentProviderLogo provider={item.kind} />,
      disabled: !allowUnavailable && !providers?.some(p => p.providerKind === item.kind && p.available),
    }))} />;
}

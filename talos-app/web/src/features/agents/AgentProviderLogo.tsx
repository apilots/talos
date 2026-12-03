import type { AppProtocol } from "@talos/sdk-core";
import { AppIcon } from "@/shared/app-icons/AppIcon";

export function AgentProviderLogo({ className = "size-4" }: { provider: AppProtocol.AgentProviderKind; className?: string }) {
  return <AppIcon alt="" className={className} id="portrait-light" />;
}
export function agentProviderName(provider: AppProtocol.AgentProviderKind) { return { kernel: "Talos" }[provider]; }

import type { AppProtocol } from "@talos/sdk-core";
import codex from "./assets/codex.svg";
import antigravity from "./assets/antigravity.svg";
import pi from "./assets/pi.svg";
import { AppIcon } from "@/shared/app-icons/AppIcon";

export function AgentProviderLogo({ provider, className = "size-4" }: { provider: AppProtocol.AgentProviderKind | "codex" | "antigravity" | "pi"; className?: string }) {
  if (provider !== "kernel") return <img alt="" className={`shrink-0 object-contain ${className}`} src={{ codex, antigravity, pi }[provider]} />;
  return <AppIcon alt="" className={className} id="portrait-light" />;
}
export function agentProviderName(provider: AppProtocol.AgentProviderKind) { return { kernel: "Talos" }[provider]; }

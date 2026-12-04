import type { AppProtocol } from "@talos/sdk-core";
import codex from "./assets/codex.svg";
import antigravity from "./assets/antigravity.svg";
import pi from "./assets/pi.svg";
import { AppIcon } from "@/shared/app-icons/AppIcon";

export const agentProviderOptions = [
  { kind: "kernel", name: "Talos", reserved: false },
  { kind: "codex", name: "Codex", reserved: true },
  { kind: "antigravity", name: "Antigravity", reserved: true },
  { kind: "pi", name: "Pi", reserved: true },
] as const;

export type AgentProviderBrand = typeof agentProviderOptions[number]["kind"];

export function agentProviderAvailable(provider: AgentProviderBrand, catalog?: AppProtocol.AgentProviderCatalog) {
  return catalog?.data.find(item => item.kind === provider)?.available ?? false;
}

export function AgentProviderLogo({ provider, className = "size-4" }: { provider: AgentProviderBrand; className?: string }) {
  if (provider !== "kernel") return <img alt="" className={`shrink-0 object-contain ${className}`} src={{ codex, antigravity, pi }[provider]} />;
  return <AppIcon alt="" className={className} id="portrait-light" />;
}
export function agentProviderName(provider: AgentProviderBrand) { return agentProviderOptions.find(item => item.kind === provider)!.name; }

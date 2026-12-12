import codex from "./assets/codex.svg";
import antigravity from "./assets/antigravity.svg";
import claude from "./assets/anthropic.svg";
import pi from "./assets/pi.svg";
import { AppIcon } from "@/shared/app-icons/AppIcon";

export const agentProviderOptions = [
  { kind: "kernel", name: "Talos" },
  { kind: "codex", name: "Codex" },
  { kind: "antigravity", name: "Antigravity" },
  { kind: "claude", name: "Claude Code" },
  { kind: "pi", name: "Pi" },
] as const;

export type AgentProviderBrand = typeof agentProviderOptions[number]["kind"];

export function AgentProviderLogo({ provider, className = "size-4" }: { provider: AgentProviderBrand; className?: string }) {
  if (provider !== "kernel") return <img alt="" className={`shrink-0 object-contain ${className}`} src={{ codex, antigravity, claude, pi }[provider]} />;
  return <AppIcon alt="" className={className} id="portrait-light" />;
}
export function agentProviderName(provider: AgentProviderBrand) { return agentProviderOptions.find(item => item.kind === provider)!.name; }

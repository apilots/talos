import type {
  AgentProviderDefaults,
  AgentProviderKind,
  ConfigResponse,
  LlmConfig,
  ProfileReadResponse,
  WebSearchToolConfig,
} from "@talos/sdk-browser";
import { getServerTalosClient, getTalosClient } from "@/shared/api/client";

export type AgentProvidersConfigResponse = Extract<ConfigResponse, { type: "agentProviders" }>;
export type LlmConfigResponse = Extract<ConfigResponse, { type: "llm" }>;
export type WebSearchConfigResponse = Extract<ConfigResponse, { type: "webSearch" }>;

export function workerRuntimeClient() {
  return getServerTalosClient().workerRuntime;
}

function resolveClient(nodeId?: string) {
  return nodeId ? getTalosClient({ nodeId }) : getTalosClient();
}

function expectConfigResponse<T extends ConfigResponse["type"]>(
  response: ConfigResponse,
  type: T,
  label: string,
): Extract<ConfigResponse, { type: T }> {
  if (response.type !== type) {
    throw new Error(`Expected ${label} config response.`);
  }
  return response as Extract<ConfigResponse, { type: T }>;
}

export async function getAgentProvidersConfig(nodeId: string) {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.config.get("agentProviders"), "agentProviders", "Agent Providers");
}

export async function updateAgentProviderDefaults(
  nodeId: string, providerKind: AgentProviderKind, defaults: AgentProviderDefaults | null,
) {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(
    await client.config.update({ type: "agentProviders", value: { providerKind, defaults } }),
    "agentProviders",
    "Agent Providers",
  );
}

export async function getLlmConfig(nodeId?: string): Promise<LlmConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.llm.get(), "llm", "llm");
}

export async function updateLlmConfig(config: LlmConfig, nodeId?: string): Promise<LlmConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.llm.update(config), "llm", "llm");
}

export async function getWebSearchConfig(): Promise<WebSearchConfigResponse> {
  return expectConfigResponse(await getTalosClient().config.get("webSearch"), "webSearch", "web search");
}

export async function updateWebSearchConfig(
  config: WebSearchToolConfig,
): Promise<WebSearchConfigResponse> {
  return expectConfigResponse(
    await getTalosClient().config.update({ type: "webSearch", value: config }),
    "webSearch",
    "web search",
  );
}

export async function getProfile(nodeId?: string): Promise<ProfileReadResponse> {
  try {
    return await getTalosClient().profile.read({ nodeId });
  } catch (error) {
    console.error("Failed to read profile data.", error);
    throw error;
  }
}

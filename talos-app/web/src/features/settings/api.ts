import type {
  AgentProviderDefaults,
  AgentProviderKind,
  BrowserPreferencesConfig,
  ConfigResponse,
  GitConfig,
  LlmConfig,
  ProfileReadResponse,
  WebSearchToolConfig,
  WorktreeConfig,
  WorktreeInventoryListResponse,
  WorktreeInventoryRemoveResponse,
} from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";

export type AgentProvidersConfigResponse = Extract<ConfigResponse, { type: "agentProviders" }>;
export type LlmConfigResponse = Extract<ConfigResponse, { type: "llm" }>;
export type WebSearchConfigResponse = Extract<ConfigResponse, { type: "webSearch" }>;
export type BrowserConfigResponse = Extract<ConfigResponse, { type: "browser" }>;
export type GitConfigResponse = Extract<ConfigResponse, { type: "git" }>;
export type WorktreeConfigResponse = Extract<ConfigResponse, { type: "worktree" }>;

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

export async function getLlmConfig(): Promise<LlmConfigResponse> {
  return expectConfigResponse(await getTalosClient().llm.get(), "llm", "llm");
}

export async function updateLlmConfig(config: LlmConfig): Promise<LlmConfigResponse> {
  return expectConfigResponse(await getTalosClient().llm.update(config), "llm", "llm");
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

export async function getBrowserConfig(nodeId?: string): Promise<BrowserConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.config.get("browser"), "browser", "browser");
}

export async function updateBrowserConfig(
  config: BrowserPreferencesConfig,
  nodeId?: string,
): Promise<BrowserConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(
    await client.config.update({ type: "browser", value: config }),
    "browser",
    "browser",
  );
}

export async function getGitConfig(nodeId?: string): Promise<GitConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.config.get("git"), "git", "git");
}

export async function updateGitConfig(
  config: GitConfig,
  nodeId?: string,
): Promise<GitConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(
    await client.config.update({ type: "git", value: config }),
    "git",
    "git",
  );
}

export async function getWorktreeConfig(nodeId?: string): Promise<WorktreeConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(await client.config.get("worktree"), "worktree", "worktree");
}

export async function updateWorktreeConfig(
  config: WorktreeConfig,
  nodeId?: string,
): Promise<WorktreeConfigResponse> {
  const client = await resolveClient(nodeId);
  return expectConfigResponse(
    await client.config.update({ type: "worktree", value: config }),
    "worktree",
    "worktree",
  );
}

export async function listWorktreeInventory(nodeId?: string): Promise<WorktreeInventoryListResponse> {
  const client = await resolveClient(nodeId);
  return client.fs.gitWorktreeInventoryList({});
}

export async function removeWorktreeInventory(
  checkout: string,
  nodeId?: string,
  mergedInto?: string,
): Promise<WorktreeInventoryRemoveResponse> {
  const client = await resolveClient(nodeId);
  return client.fs.gitWorktreeInventoryRemove({ checkout, mergedInto });
}

export async function getProfile(nodeId?: string): Promise<ProfileReadResponse> {
  try {
    return await getTalosClient().profile.read({ nodeId });
  } catch (error) {
    console.error("Failed to read profile data.", error);
    throw error;
  }
}

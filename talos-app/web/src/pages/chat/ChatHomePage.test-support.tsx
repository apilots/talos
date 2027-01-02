import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { installMemoryPersistence } from "@/shared/store/app-store.test-support";
import type { ComponentProps } from "react";
import { useAppStore } from "@/shared/store/app-store";
import { createDefaultProjects } from "@/shared/types/domain";
import { setTalosClientFactory, resetTalosClientFactory, type TalosWebClient } from "@/shared/api/client";


export { renderWithQueryClient as render } from "@/shared/test/query-wrapper";

let testProjects = createDefaultProjects();
const composer = vi.hoisted(() => ({ real: false, nextSession: 0, catalog: vi.fn<(nodeId?: string, agentId?: string, providerKind?: import("@talos/sdk-browser").AgentProviderKind) => import("@talos/sdk-browser").ModelListResponse | Error | null | undefined>() }));
const startTurn = vi.hoisted(() => vi.fn());
const createProjectMutateAsync = vi.fn();
export const setActiveProjectIdMock = vi.fn((projectId: string) => {
  useAppStore.setState({ activeProjectId: projectId });
});

vi.mock("@/features/chat", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/features/chat")>();
  return { ...actual,
  ChatComposer: (props: ComponentProps<typeof actual.ChatComposer>) => {
    if (composer.real) return <actual.ChatComposer {...props} />;
    const { activeProjectId, automationCommands, onPermissionModeChange, onSend,
      permissionMode, reasoningLevel, selectedModel } = props;
    return (
    <div>
      <span data-testid="composer-project">{activeProjectId}</span>
      <span data-testid="composer-automation">{automationCommands?.map((command) => command.mode).join(", ")}</span>
      <span data-testid="composer-model">{selectedModel}</span>
      <span data-testid="composer-reasoning">{reasoningLevel}</span>
      <span data-testid="composer-permission">{permissionMode}</span>
      <button onClick={() => props.onModelChange?.("ollama:llama-3.3")}>Select Llama</button>
      <button onClick={() => onPermissionModeChange?.("approveForMe")}>Approve for me</button>
      <button onClick={() => void onSend([])}>Send</button>
      <button onClick={() => void onSend([], "goal")}>Send Goal</button>
      <button onClick={() => void onSend([], "loop")}>Send Loop</button>
    </div>
    );
  },
  useCreateProjectMutation: () => ({
    mutateAsync: createProjectMutateAsync,
  }),
  generateSessionId: () => `session-${++composer.nextSession}`,
  useModelsQuery: (nodeId?: string, agentId?: string, providerKind?: import("@talos/sdk-browser").AgentProviderKind) => {
    const catalog = composer.catalog(nodeId, agentId, providerKind);
    if (catalog instanceof Error) return { error: catalog, isError: true };
    return { data: catalog === null ? undefined : catalog ?? {
      defaultPermissionMode: "approveForMe",
      defaultModelSelection: {
        modelRef: { provider: "openrouter", id: "tencent/hy3:free" },
        reasoningEffort: "high",
      },
      models: [
        { provider: "ollama", id: "llama-3.3", name: "Llama 3.3", input: ["text", "image"], reasoning: true, reasoning_effort: "high", selection_capabilities: { reasoning: "toggle", default_reasoning_effort: "high", default_fast: false } },
        {
          provider: "openrouter",
          id: "tencent/hy3:free",
          name: "Tencent HY3 Free",
          input: ["text", "image"],
          reasoning: true, reasoning_effort: "high",
          selection_capabilities: { reasoning: "toggle", default_reasoning_effort: "high", default_fast: false },
        },
      ],
    } };
  },
  useProjectsView: () => ({
    activeProjectId: useAppStore.getState().activeProjectId,
    projects: testProjects,
    setActiveProjectId: setActiveProjectIdMock,
  }),
};
});


afterEach(() => {
  cleanup(); resetTalosClientFactory(); vi.unstubAllGlobals();
});

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.clearAllMocks();
  startTurn.mockReset().mockResolvedValue({ turnId: "turn-1", messageId: "message-1" });
  composer.catalog.mockReset();
  composer.real = false; composer.nextSession = 0;
  setTalosClientFactory(() => ({ agentProviders: { list: vi.fn().mockResolvedValue({ data: [{ providerKind: "kernel", available: true }] }) }, turns: { start: startTurn }, fs: { gitCheckout: vi.fn().mockResolvedValue({ checkout: null }) }, automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) } }) as unknown as TalosWebClient);

  installMemoryPersistence();

  const [unboundProject] = createDefaultProjects();
  testProjects = [
      unboundProject,
      {
        id: "project-1",
        name: "alpha",
        directory: "/workspace/alpha",
        createdAt: 1,
        updatedAt: 2,
        origin: "server",
        sessionCount: 1,
      },
    ];
  useAppStore.setState({
    activeProjectId: "missing-project",
    composerDrafts: {},
    composerRequests: {},
  });
});


vi.mock("@/features/computers", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/features/computers")>();
  return {
    ...actual,
    useComputers: () => ({ selectedId: "local", selected: { available: true } }),
    useProductScope: () => "test-scope",
    ComputerContext: () => null,
  };
});

export { composer, startTurn };

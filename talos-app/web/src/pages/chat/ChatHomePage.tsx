import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { automationRequestError, prepareAutomationMessage } from "@/features/automation";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { sessionPath } from "@/shared/api/session-route";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";

import {
  ChatComposer,
  type ChatComposerProps,
  type ComposerGitDraft,
  generateSessionId,
  restoreComposerRequest,
  createInitialTurnRequest,
  startTimelineTurn,
  modelSelectionForRef,
  supportedAttachmentKinds,
  modelInfoForRef,
  modelPickerOptions,
  modelRefForKey,
  modelRefKey,
  reasoningLevelForEffort,
  agentModelSelection,
  useCreateProjectMutation,
  useComposerGitPlacement,
  useProjectsView,
} from "@/features/chat";
import { useComputers, useProductScope } from "@/features/computers";
import { useAppStore } from "@/shared/store/app-store";
import { resolveProjectView, UNBOUND_PROJECT_ID } from "@/shared/types/domain";
import type {
  AgentRef,
  AutomationMode,
  FileInfo,
  ModelSelection,
  StartTurnRequest,
  UserPermissionMode,
} from "@talos/sdk-browser";

import { composerColumn, conversationInsets } from "./conversation-layout";
import { useSessionProviderDraft } from "./useSessionProviderDraft";

interface HomeLocationState {
  initialDraft?: string;
}

export function ChatHomePage() {
  const computers = useComputers();
  const scope = useProductScope();
  const [gitDrafts, setGitDrafts] = useState<Record<string, ComposerGitDraft | undefined>>({});
  const nodeId = computers.selectedId;
  const draftKey = JSON.stringify([scope, nodeId, "home"]);
  return <LocalChatHomeForm key={draftKey} draftKey={draftKey} nodeId={nodeId} scope={scope}
    canSend={Boolean(computers.selected?.available)} gitDraft={gitDrafts[draftKey]}
    onGitDraftChange={(draft) => setGitDrafts((current) => ({ ...current, [draftKey]: draft }))} />;
}

interface HomeFormProps extends Pick<ChatComposerProps, "placeholder"> {
  initialModelSelection?: ModelSelection;
  agentRef?: AgentRef;
  onStarted?: (sessionId: string) => void;
  canSend: boolean;
  draftKey: string;
  nodeId?: string;
  scope: string;
}

type HomeDestination =
  | { kind: "agent"; sessionId?: string }
  | {
    kind: "local";
    restored?: StartTurnRequest;
    projects: Pick<ChatComposerProps, "projects" | "activeProjectId" | "onProjectChange" | "onCreateProject">;
    git: ReturnType<typeof useComposerGitPlacement>;
    createRequest: typeof createInitialTurnRequest;
  };

function createAgentConversationTurnRequest(
  sessionId: string,
  text: string,
  options: Parameters<typeof createInitialTurnRequest>[2] = {},
): StartTurnRequest {
  const request = createInitialTurnRequest(sessionId, text, options);
  delete request.projectId;
  delete request.currentDirectory;
  return request;
}

function LocalChatHomeForm({ gitDraft, onGitDraftChange, ...form }: HomeFormProps & {
  gitDraft?: ComposerGitDraft;
  onGitDraftChange: (draft?: ComposerGitDraft) => void;
}) {
  const { canSend, draftKey, nodeId, scope } = form;
  const { projects, activeProjectId, setActiveProjectId } = useProjectsView(nodeId);
  const createProject = useCreateProjectMutation(nodeId);
  const [restored] = useState(() => {
    const pending = useAppStore.getState().composerRequests[draftKey];
    return pending ? restoreComposerRequest(pending.body) : undefined;
  });
  const [projectOverride, setProjectOverride] = useState(restored?.projectId);
  const selectedProject = projectOverride === undefined ? activeProjectId : projectOverride ?? UNBOUND_PROJECT_ID;
  const activeProject = resolveProjectView(projects, selectedProject);
  const projectId = activeProject?.id === UNBOUND_PROJECT_ID ? undefined : activeProject?.id;
  const git = useComposerGitPlacement({
    scope, nodeId, projectId, enabled: canSend,
    draft: {
      value: gitDraft ?? (restored?.projectId ? { owner: restored.projectId, placement: restored.gitPlacement ?? undefined } : undefined),
      onChange: onGitDraftChange,
    },
  });
  useEffect(() => {
    if (!form.agentRef && projectOverride === undefined && activeProject && activeProject.id !== activeProjectId) {
      setActiveProjectId(activeProject.id);
    }
  }, [activeProject, activeProjectId, projectOverride, setActiveProjectId, form.agentRef]);
  function changeProject(id: string) {
    if (id === selectedProject) return;
    onGitDraftChange();
    if (form.agentRef) { setProjectOverride(id); return; }
    setProjectOverride(undefined);
    setActiveProjectId(id);
  }
  return <ChatHomeForm {...form} destination={{
    kind: "local", restored, git,
    projects: {
      projects, activeProjectId: projectOverride === undefined ? activeProject?.id ?? activeProjectId : selectedProject,
      onProjectChange: changeProject,
      onCreateProject: async (input) => changeProject((await createProject.mutateAsync(input)).id),
    },
    createRequest: (sessionId, text, options) => ({
      ...createInitialTurnRequest(sessionId, text, {
        ...options, project: activeProject, gitPlacement: git.requestPlacement(),
      }),
      ...(projectOverride !== undefined ? { projectId: projectOverride } : {}),
    }),
  }} />;
}

export function ChatHomeForm({
  canSend, destination, draftKey, nodeId, scope, agentRef, onStarted, initialModelSelection, placeholder,
}: HomeFormProps & { destination: HomeDestination }) {
  const local = destination.kind === "local" ? destination : undefined;
  const agentSessionId = destination.kind === "agent" ? destination.sessionId : undefined;
  const createRequest = local?.createRequest ?? createAgentConversationTurnRequest;
  const readPending = () => {
    const pending = useAppStore.getState().composerRequests[draftKey];
    return local || pending?.sessionId === agentSessionId ? pending : undefined;
  };
  const { t } = useTranslation(["chat", "agents"]);
  const navigate = useNavigate();
  const location = useLocation();
  const locationState = location.state as HomeLocationState | null;
  const [restored] = useState(() => {
    if (local) return local.restored;
    const pending = readPending();
    return pending ? restoreComposerRequest(pending.body) : undefined;
  });
  const restoredFileIds = useMemo(() => restored?.input.content.flatMap(item => item.type === "file" ? [item.fileId] : []) ?? [], [restored]);
  const restoredMode = restored?.input.content.find(item => item.type === "skillSelection")?.name;
  const edits = useRef(0);
  const editSubmission = () => { edits.current += 1; useAppStore.getState().saveComposerRequest(draftKey); };
  const admission = useMemo(() => ({ draftKey }), [draftKey]);
  const ownerRef = useRef<typeof admission | undefined>(admission);
  ownerRef.current = admission;
  useEffect(() => { ownerRef.current = admission; return () => { ownerRef.current = undefined; }; }, [admission]);
  const commands = useQuery({ queryKey: ["talos", scope, "automation-commands", nodeId],
    queryFn: async () => (await getTalosClient({ nodeId })).automation.commandCatalog({}),
    enabled: canSend, staleTime: Infinity });
  const savedDraft = useAppStore((state) => state.composerDrafts[draftKey] ?? "");
  const saveDraft = useAppStore((state) => state.saveComposerDraft);
  const draft = locationState?.initialDraft ?? savedDraft;
  const setDraft = (text: string) => { edits.current += 1; saveDraft(draftKey, text); };
  const [draftSelection, setDraftSelection] = useState(restored?.modelSelection ?? undefined);
  const [permissionMode, setPermissionMode] = useState<UserPermissionMode | null>(restored?.userPermissionMode ?? null);
  const { providerKind, providerError, providerReady, providerPicker, catalog, markSubmitted } = useSessionProviderDraft(
    nodeId, agentRef?.agentId, restored?.providerKind, Boolean(local && !agentRef && nodeId), canSend,
    () => { editSubmission(); setDraftSelection(undefined); setPermissionMode(null); },
    Boolean(local?.projects.activeProjectId && local.projects.activeProjectId !== UNBOUND_PROJECT_ID),
  );
  const { data: modelCatalog, isError: catalogError } = catalog;
  const models = modelCatalog?.models;
  const requested = draftSelection ?? initialModelSelection;
  const defaultRef = modelCatalog?.defaultModelSelection?.modelRef;
  const removed = requested?.modelRef.id && models && !modelInfoForRef(models, requested.modelRef)
    && (!defaultRef || modelRefKey(defaultRef) !== modelRefKey(requested.modelRef));
  const savedSelection = removed ? undefined : requested;
  const nativeSelection = agentModelSelection(modelCatalog, savedSelection);
  const selection = nativeSelection ?? savedSelection ?? modelCatalog?.defaultModelSelection;
  const selectedModel = selection?.modelRef;
  const selectedReasoningLevel = reasoningLevelForEffort(selection?.reasoningEffort ?? null);
  const selectedModelInfo = modelInfoForRef(models, selectedModel);

  useEffect(() => {
    if (!locationState?.initialDraft) {
      return;
    }
    saveDraft(draftKey, locationState.initialDraft);
    void navigate(location.pathname, { replace: true, state: null });
  }, [draftKey, saveDraft, location.pathname, locationState?.initialDraft, navigate]);

  async function handleStartSession(
    initialPrompt?: string,
    attachments: Pick<FileInfo, "fileId">[] = [],
    mode?: AutomationMode,
  ) {
    if (!canSend || !providerReady) return;
    const revision = edits.current;
    const pending = readPending();
    const sessionId = agentSessionId ?? pending?.sessionId ?? generateSessionId();
    let request: StartTurnRequest;
    if (pending) request = restoreComposerRequest(pending.body);
    else {
      const prepared = await prepareAutomationMessage(initialPrompt ?? "", mode, nodeId);
      if (ownerRef.current !== admission) return;
      if (prepared.kind === "management") throw automationRequestError("chatRequired");
      request = createRequest(sessionId, prepared.prompt.trim(), {
        nodeId, skillSelection: prepared.skillSelection,
        fileIds: attachments.map(file => file.fileId),
        modelSelection: savedSelection,
        userPermissionMode: permissionMode ?? undefined,
      });
    }
    if (!agentRef && !pending && providerKind) request.providerKind = providerKind;
    const submission = pending ?? { sessionId, body: JSON.stringify(request), requestId: generateSessionId() };
    if (edits.current === revision) useAppStore.getState().saveComposerRequest(admission.draftKey, submission);
    request.clientRequestId = submission.requestId;
    markSubmitted(true);
    try {
      await startTimelineTurn(request);
    } catch (error) {
      markSubmitted(false);
      throw error;
    }
    // Clear only the input acknowledged by the service.
    const current = useAppStore.getState();
    if (current.composerRequests[admission.draftKey]?.requestId === submission.requestId) {
      current.saveComposerRequest(admission.draftKey);
      if (current.composerDrafts[admission.draftKey] === initialPrompt) saveDraft(admission.draftKey, "");
      if (edits.current === revision) local?.git.clearSubmitted();
    }
    if (ownerRef.current === admission) {
      if (onStarted) onStarted(sessionId);
      else void navigate(sessionPath(sessionId, request.nodeId));
    }
  }

  return (
    <div className={agentRef ? `agent-chat-empty ${conversationInsets}` : "flex h-full flex-col items-center justify-center px-4 sm:px-8"}>
      <div className={agentRef ? composerColumn : "w-full max-w-[660px]"}>
        {!agentRef && <h1 className="mb-6 text-center text-xl sm:mb-8 sm:text-[26px] font-semibold tracking-tight text-ink">
          {t("chat:startPromptTitle")}
        </h1>}
        {providerError ? <p role="alert" className="mb-2 text-xs text-danger">{userVisibleErrorMessage(providerError, t("agents:providersFailed"))}</p> : null}
        <ChatComposer placeholder={placeholder}
          nativeSlashPassthrough={Boolean(nativeSelection)}
          key={draftKey}
          initialFileIds={restoredFileIds}
          initialMode={restoredMode === "goal" || restoredMode === "loop" ? restoredMode : undefined}
          onInputChange={editSubmission}
          nodeId={nodeId}
          gitReadError={local?.git.errorMessage}
          gitSettings={local?.git.settings ? {
            ...local.git.settings,
            onChange: (placement) => { editSubmission(); local.git.settings?.onChange(placement); },
          } : undefined}
          automationCommands={commands.data?.data}
          activeProjectId={local?.projects.activeProjectId ?? UNBOUND_PROJECT_ID}
          disabled={!canSend}
          submitDisabled={!providerReady}
          agentProviderPicker={providerPicker}
          modelRefresh={agentRef || (providerKind && providerKind !== "kernel") ? catalog.manualRefresh : undefined}
          draft={draft}
          isStreaming={false}
          models={modelPickerOptions(models)}
          permissionModes={modelCatalog?.permissionModes}
          onCreateProject={local?.projects.onCreateProject ? async (input) => {
            await local.projects.onCreateProject?.(input);
            editSubmission();
          } : undefined}
          onDraftChange={setDraft}
          onModelChange={(model) => {
            const modelRef = modelRefForKey(model);
            if (!modelRef) {
              return;
            }
            editSubmission();
            setDraftSelection(modelSelectionForRef(models, modelRef, undefined, modelCatalog?.defaultModelSelection));
          }}
          defaultPermissionMode={catalogError ? undefined : modelCatalog?.defaultPermissionMode}
          onPermissionModeChange={(mode) => { editSubmission(); setPermissionMode(mode); }}
          onProjectChange={(projectId) => {
            if (!local || projectId === local.projects.activeProjectId) return;
            editSubmission();
            local.projects.onProjectChange(projectId);
          }}
          onReasoningLevelChange={(level) => { editSubmission(); setDraftSelection(modelSelectionForRef(models, selectedModel, level, modelCatalog?.defaultModelSelection)); }}
          onSend={(attachments, mode) => handleStartSession(draft, attachments, mode)}
          permissionMode={permissionMode}
          projects={local?.projects.projects ?? []}
          selectedModel={selectedModel ? modelRefKey(selectedModel) : undefined}
          reasoningLevel={selectedReasoningLevel}
          supportedAttachmentKinds={supportedAttachmentKinds(modelCatalog?.agentInput ?? selectedModelInfo?.input)}
          showProjectSelector={Boolean(local)}
        />
      </div>
    </div>
  );
}

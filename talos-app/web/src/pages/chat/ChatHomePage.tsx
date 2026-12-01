import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { automationRequestError, prepareAutomationMessage } from "@/features/automation";
import { getTalosClient } from "@/shared/api/client";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { sessionPath } from "@/shared/api/session-route";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router-dom";

import {
  ChatComposer,
  type ComposerComputerTarget,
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
  reasoningLevelForModel,
  useCreateProjectMutation,
  useComposerGitContext,
  useModelsQuery,
  useProjectsView,
} from "@/features/chat";
import { taloHasConversation, useComputers, useManagedWorkerStatus, useProductScope } from "@/features/computers";
import { useAppStore } from "@/shared/store/app-store";
import { resolveProjectView, UNBOUND_PROJECT_ID } from "@/shared/types/domain";
import type {
  AppProtocol,
  AutomationMode,
  FileInfo,
  ModelRef,
  StartTurnRequest,
  UserPermissionMode,
} from "@talos/sdk-browser";
import type { ReasoningLevel } from "@/shared/types/ui";

type GitDraft = { projectId: string; placement?: AppProtocol.GitPlacement };

interface HomeLocationState {
  initialDraft?: string;
}

export function ChatHomePage() {
  const computers = useComputers();
  const scope = useProductScope();
  const { status } = useManagedWorkerStatus();
  const instance = status.data?.instance;
  const cloud = taloHasConversation(instance) ? instance : undefined;
  const cloudAvailable = Boolean(status.isEnabled && !status.error && status.data?.enabled &&
    (cloud?.phase === "ready" || cloud?.phase === "sleeping"));
  const [target, setTarget] = useState<ComposerComputerTarget>("local");
  const [gitDrafts, setGitDrafts] = useState<Record<string, GitDraft | undefined>>({});
  const isCloud = target === "cloudTalo";
  const nodeId = isCloud ? cloud?.nodeId : computers.selectedId;
  const canSend = isCloud ? cloudAvailable : Boolean(computers.selected?.available);
  const draftKey = JSON.stringify([scope, nodeId, "home"]);
  return <ChatHomeForm
    key={draftKey}
    {...{ canSend, cloudAvailable, draftKey, nodeId, scope, target }}
    cloudSessionId={isCloud ? cloud?.conversationSessionId : undefined}
    localNodeId={computers.selectedId}
    gitDraft={gitDrafts[draftKey]}
    onGitDraftChange={(draft) => setGitDrafts((current) => ({ ...current, [draftKey]: draft }))}
    onTargetChange={setTarget}
  />;
}

interface HomeFormProps {
  canSend: boolean;
  cloudAvailable: boolean;
  cloudSessionId?: string;
  draftKey: string;
  gitDraft?: GitDraft;
  onGitDraftChange: (draft?: GitDraft) => void;
  localNodeId?: string;
  nodeId?: string;
  onTargetChange: (target: ComposerComputerTarget) => void;
  scope: string;
  target: ComposerComputerTarget;
}

function ChatHomeForm({
  canSend, cloudAvailable, cloudSessionId, draftKey, gitDraft, localNodeId, nodeId, onGitDraftChange, onTargetChange, scope, target,
}: HomeFormProps) {
  const isCloud = target === "cloudTalo";
  const { t } = useTranslation(["chat"]);
  const navigate = useNavigate();
  const location = useLocation();
  const locationState = location.state as HomeLocationState | null;
  const { data: modelCatalog } = useModelsQuery(nodeId);
  const models = modelCatalog?.models;
  const projectsView = useProjectsView(localNodeId);
  const createProject = useCreateProjectMutation();
  const projects = projectsView.projects;
  const activeProjectId = projectsView.activeProjectId;
  const setActiveProjectId = projectsView.setActiveProjectId;
  const [restored] = useState<StartTurnRequest | undefined>(() => {
    const pending = useAppStore.getState().composerRequests[draftKey];
    if (isCloud && pending?.sessionId !== cloudSessionId) return undefined;
    return pending ? restoreComposerRequest(pending.body) : undefined;
  });
  const restoredFileIds = useMemo(() => restored?.input.content.flatMap(item => item.type === "file" ? [item.fileId] : []) ?? [], [restored]);
  const restoredMode = restored?.input.content.find(item => item.type === "skillSelection")?.name;
  const [projectOverride, setProjectOverride] = useState(restored?.projectId);
  const selectedProjectId = projectOverride === undefined ? activeProjectId : projectOverride ?? UNBOUND_PROJECT_ID;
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
  const [selectedModel, setSelectedModel] = useState<ModelRef | undefined>(restored?.modelSelection?.modelRef);
  const [selectedReasoningLevel, setSelectedReasoningLevel] = useState<ReasoningLevel>(reasoningLevelForEffort(restored?.modelSelection?.reasoningEffort ?? null));
  const [permissionMode, setPermissionMode] = useState<UserPermissionMode>(restored?.userPermissionMode ?? "fullAccess");
  const selectedModelInfo = modelInfoForRef(models, selectedModel);

  const activeProject = useMemo(
    () => resolveProjectView(projects, selectedProjectId),
    [selectedProjectId, projects],
  );

  const projectId = activeProject?.id !== UNBOUND_PROJECT_ID ? activeProject?.id : undefined;
  const gitQuery = useComposerGitContext({ scope, nodeId, projectId, enabled: !isCloud && canSend });
  const gitContext = !isCloud && !gitQuery.error ? gitQuery.data?.checkout : undefined;
  const placement = projectId && gitDraft?.projectId === projectId
    ? gitDraft.placement
    : projectId && restored?.projectId === projectId ? restored.gitPlacement ?? undefined : undefined;

  useEffect(() => {
    const defaultSelection = modelCatalog?.defaultModelSelection;
    if (!selectedModel && defaultSelection) {
      setSelectedModel(defaultSelection.modelRef);
      setSelectedReasoningLevel(reasoningLevelForEffort(defaultSelection.reasoningEffort));
    }
  }, [modelCatalog, selectedModel]);

  useEffect(() => {
    if (!isCloud && projectOverride === undefined && activeProject && activeProject.id !== activeProjectId) {
      setActiveProjectId(activeProject.id);
    }
  }, [activeProject, activeProjectId, isCloud, projectOverride, setActiveProjectId]);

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
    if (!canSend) return;
    const revision = edits.current;
    const savedRequest = useAppStore.getState().composerRequests[admission.draftKey];
    const pending = isCloud && savedRequest?.sessionId !== cloudSessionId ? undefined : savedRequest;
    const sessionId = cloudSessionId ?? pending?.sessionId ?? generateSessionId();
    let request: StartTurnRequest;
    if (pending) request = restoreComposerRequest(pending.body);
    else {
      const prepared = await prepareAutomationMessage(initialPrompt ?? "", mode, nodeId, isCloud);
      if (ownerRef.current !== admission) return;
      if (prepared.kind === "management") throw automationRequestError("chatRequired");
      request = createInitialTurnRequest(sessionId, prepared.prompt.trim(), {
        nodeId, skillSelection: prepared.skillSelection,
        fileIds: attachments.map(file => file.fileId),
        modelSelection: modelSelectionForRef(models, selectedModel, selectedReasoningLevel),
        userPermissionMode: permissionMode, project: isCloud ? undefined : activeProject,
      });
      if (!isCloud && projectOverride !== undefined) request.projectId = projectOverride;
      if (!isCloud && placement) {
        if (gitQuery.error) throw gitQuery.error;
        request.gitPlacement = placement;
      }
    }
    if (isCloud) {
      delete request.projectId;
      delete request.currentDirectory;
      delete request.gitPlacement;
    }
    const submission = pending ?? { sessionId, body: JSON.stringify(request), requestId: generateSessionId() };
    if (edits.current === revision) useAppStore.getState().saveComposerRequest(admission.draftKey, submission);
    request.clientRequestId = submission.requestId;
    await startTimelineTurn(request);
    // Clear only the input acknowledged by the service.
    const current = useAppStore.getState();
    if (current.composerRequests[admission.draftKey]?.requestId === submission.requestId) {
      current.saveComposerRequest(admission.draftKey);
      if (current.composerDrafts[admission.draftKey] === initialPrompt) saveDraft(admission.draftKey, "");
      if (!isCloud && edits.current === revision) onGitDraftChange();
    }
    if (ownerRef.current === admission) void navigate(isCloud ? "/talo" : sessionPath(sessionId, request.nodeId));
  }

  async function handleCreateProject(input: string | { directory: string; name?: string }) {
    const project = await createProject.mutateAsync(input);
    handleProjectChange(project.id);
  }

  function handleProjectChange(projectId: string) {
    if (projectId === selectedProjectId) return;
    editSubmission(); onGitDraftChange(); setProjectOverride(undefined); setActiveProjectId(projectId);
  }

  function handlePermissionModeChange(mode: UserPermissionMode) {
    if (mode === permissionMode) return;
    if (
      mode === "fullAccess" &&
      permissionMode !== "fullAccess" &&
      !window.confirm(t("chat:fullAccessConfirmation"))
    ) {
      return;
    }
    editSubmission(); setPermissionMode(mode);
  }

  return (
    <div className="flex h-full flex-col items-center justify-center px-8">
      <div className="w-full max-w-[660px]">
        <h1 className="mb-8 text-center text-[26px] font-semibold tracking-tight text-ink">
          {t("chat:startPromptTitle")}
        </h1>
        {!isCloud && gitQuery.error ? (
          <p role="status" className="mb-2 text-xs text-danger">
            {apiErrorMessage(userVisibleError(gitQuery.error, t("gitSettings.readFailed")))}
          </p>
        ) : null}
        <ChatComposer
          key={draftKey}
          initialFileIds={restoredFileIds}
          initialMode={restoredMode === "goal" || restoredMode === "loop" ? restoredMode : undefined}
          onInputChange={editSubmission}
          nodeId={nodeId}
          computerPicker={{ target, cloudAvailable, onChange: onTargetChange }}
          gitSettings={gitContext && projectId ? {
            context: gitContext, placement,
            onChange: (choice) => { editSubmission(); onGitDraftChange({ projectId, placement: choice }); },
          } : undefined}
          automationCommands={commands.data?.data}
          activeProjectId={isCloud ? UNBOUND_PROJECT_ID : projectOverride === undefined ? activeProject?.id ?? activeProjectId : selectedProjectId}
          disabled={!canSend}
          draft={draft}
          isStreaming={false}
          models={modelPickerOptions(models)}
          onCreateProject={handleCreateProject}
          onDraftChange={setDraft}
          onModelChange={(model) => {
            const modelRef = modelRefForKey(model);
            if (!modelRef) {
              return;
            }
            editSubmission();
            setSelectedModel(modelRef);
            setSelectedReasoningLevel(reasoningLevelForModel(models, modelRef));
          }}
          onPermissionModeChange={handlePermissionModeChange}
          onProjectChange={handleProjectChange}
          onReasoningLevelChange={(level) => { editSubmission(); setSelectedReasoningLevel(level); }}
          onSend={(attachments, mode) => handleStartSession(draft, attachments, mode)}
          permissionMode={permissionMode}
          projects={projects}
          selectedModel={selectedModel ? modelRefKey(selectedModel) : undefined}
          reasoningLevel={selectedReasoningLevel}
          supportedAttachmentKinds={supportedAttachmentKinds(selectedModelInfo)}
          showProjectSelector={!isCloud}
        />
      </div>
    </div>
  );
}

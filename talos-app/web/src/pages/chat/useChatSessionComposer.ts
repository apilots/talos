import { useSessionAutomation } from "@/features/automation";
import { automationRequestError, prepareAutomationMessage } from "@/features/automation";
import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useProductScope } from "@/features/computers";
import {
  buildSwarmResumePrompt,
  buildSwarmStartPrompt,
  isLiveSwarmStatus,
  useInvalidateSwarm,
  useResumeSwarmMutation,
} from "@/features/swarm";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import type { ModelListResponse, ModelRef, SessionInfo } from "@talos/sdk-browser";

import {
  agentModelSelection,
  modelInfoForRef,
  modelPickerOptions,
  modelRefForKey,
  modelRefKey,
  modelSelectionForRef,
  reasoningLevelForEffort,
  reasoningLevelForModel,
  supportedAttachmentKinds,
  useConfiguredSessionModelSelection,
  useUpdateSessionModelMutation,
  useUpdateSessionPermissionModeMutation,
  type ChatComposerProps,
  type useChatSession,
  type useProjectsView,
} from "@/features/chat";
import { UNBOUND_PROJECT_ID } from "@/shared/types/domain";
import type { ReasoningLevel } from "@/shared/types/ui";
import { useSessionCommands } from "./useSessionCommands";
import { useSelectedSessionProject } from "./useSelectedSessionProject";

interface UseChatSessionComposerOptions {
  chat: ReturnType<typeof useChatSession>;
  modelCatalog?: ModelListResponse;
  defaultPermissionMode?: ChatComposerProps["defaultPermissionMode"];
  projectsView: ReturnType<typeof useProjectsView>;
  session?: SessionInfo;
  sessionId: string;
  nodeId?: string;
  managedTalo: boolean;
  canSend: boolean;
  stageOfflineAttachments: boolean;
  taloConversation?: boolean;
  onTurnSubmit?: () => void;
}

/** Owns session-specific model, project, permission, and command wiring for the Composer. */
export function useChatSessionComposer({
  chat,
  modelCatalog,
  defaultPermissionMode,
  projectsView,
  session,
  sessionId,
  nodeId,
  managedTalo,
  canSend,
  stageOfflineAttachments,
  taloConversation = false,
  onTurnSubmit,
}: UseChatSessionComposerOptions) {
  const [draftModel, setDraftModel] = useState<ModelRef>();
  const [draftReasoningLevel, setDraftReasoningLevel] = useState<ReasoningLevel>();
  const [draftProjectId, setDraftProjectId] = useState<string>();
  const { mutate: updateSessionModel } = useUpdateSessionModelMutation(sessionId);
  const configuredSelection = useConfiguredSessionModelSelection({
    catalog: modelCatalog,
    selection: session?.modelSelection,
    sessionId,
    updateSelection: updateSessionModel,
  });
  const activeSessionModelSelection = agentModelSelection(modelCatalog, configuredSelection) ?? configuredSelection;
  const models = modelCatalog?.models;
  const currentModelRef = activeSessionModelSelection?.modelRef
    ?? draftModel
    ?? modelCatalog?.defaultModelSelection.modelRef;
  const currentModel = currentModelRef ? modelRefKey(currentModelRef) : undefined;
  const currentModelInfo = modelInfoForRef(models, currentModelRef);
  const currentReasoningLevel = activeSessionModelSelection
    ? reasoningLevelForEffort(activeSessionModelSelection.reasoningEffort)
    : draftReasoningLevel ?? (draftModel
        ? reasoningLevelForModel(models, draftModel)
        : reasoningLevelForEffort(modelCatalog?.defaultModelSelection.reasoningEffort ?? null));
  const [draftMode, setDraftMode] = useState<SessionInfo["effectiveMode"]>(null);
  const updatePermission = useUpdateSessionPermissionModeMutation(sessionId);
  const sessionCommands = useSessionCommands({
    onHistoryCleared: chat.restartTimeline,
    contextCompaction: chat.contextCompaction,
    onCompactionObservationChange: chat.setCompactionObservationActive,
    sessionId,
  });
  const { boundProject, selectedProjectId } = useSelectedSessionProject({
    activeProjectId: taloConversation ? UNBOUND_PROJECT_ID : projectsView.activeProjectId,
    draftProjectId,
    projects: projectsView.projects,
    sessionExists: Boolean(session),
    sessionProjectId: session?.projectId,
  });
  const composerModels = modelPickerOptions(models);
  const currentModelLabel = composerModels.find((model) => model.id === currentModel)?.name
    ?? currentModel
    ?? "Unknown";

  const automation = { ...useSessionAutomation(sessionId, Boolean(session)), activeTurn: chat.automationTurn };
  const scope = useProductScope();
  const invalidateSwarm = useInvalidateSwarm(sessionId);
  const resumeSwarm = useResumeSwarmMutation(sessionId);
  const openWorkspaceWindow = useAppStore((state) => state.openWorkspaceWindow);
  const owner = JSON.stringify([scope, sessionId, session?.nodeId ?? nodeId]);
  const ownerRef = useRef<string | undefined>(owner);
  ownerRef.current = canSend ? owner : undefined;
  useEffect(() => {
    ownerRef.current = canSend ? owner : undefined;
    return () => { ownerRef.current = undefined; };
  }, [canSend, owner]);
  const initialCommands = useQuery({ queryKey: ["talos", scope, "automation-commands", nodeId],
    queryFn: async () => (await getTalosClient({ nodeId })).automation.commandCatalog({}),
    enabled: !session && Boolean(nodeId), staleTime: Infinity });

  const props: ChatComposerProps = {
    nodeId,
    disabled: !canSend,
    attachmentsDisabled: !canSend && !stageOfflineAttachments,
    automation: session ? automation : undefined,
      automationCommands: session ? automation.commands : initialCommands.data?.data,
    activeProjectId: selectedProjectId,
    commandResponse: sessionCommands.response,
    commandStatus: {
      model: currentModelLabel,
      project: boundProject?.name,
      reasoningLevel: currentReasoningLevel,
      sessionId,
      state: chat.isStreaming ? "running" : "ready",
    },
    contextUsage: session?.usage?.context,
    draft: chat.draft,
    inputHistory: chat.inputHistory,
    isCancelling: chat.isCancelling,
    isStreaming: chat.isStreaming,
    messageQueue: {
      ...chat.messageQueue,
      start: async (messageId) => {
        onTurnSubmit?.();
        return chat.messageQueue.start(messageId);
      },
    },
    models: composerModels,
    permissionModes: modelCatalog?.permissionModes,
    onCancel: () => void chat.stopResponse(),
    onCommand: sessionCommands.execute,
    onDismissCommandResponse: sessionCommands.dismissResponse,
    onDraftChange: chat.setDraft,
    onModelChange: (model) => {
      if (sessionCommands.compactionStage) {
        return;
      }
      const modelRef = modelRefForKey(model);
      if (!modelRef) {
        return;
      }
      const modelLabel = composerModels.find((option) => option.id === model)?.name ?? model;
      if (!session) {
        setDraftModel(modelRef);
        const reasoningLevel = reasoningLevelForModel(models, modelRef);
        setDraftReasoningLevel(reasoningLevel);
        sessionCommands.showModelChanged(modelLabel, reasoningLevel);
        return;
      }
      const modelSelection = modelSelectionForRef(models, modelRef, undefined, modelCatalog?.defaultModelSelection);
      if (modelSelection) {
        const reasoningLevel = reasoningLevelForEffort(modelSelection.reasoningEffort);
        updateSessionModel(modelSelection, {
          onError: (error) => sessionCommands.showModelChangeFailed(
            modelLabel,
            error,
            reasoningLevel,
          ),
          onSuccess: () => sessionCommands.showModelChanged(modelLabel, reasoningLevel),
        });
      }
    },
    onPermissionModeChange: (mode) => {
      if (session) updatePermission.mutate(mode);
      else setDraftMode(mode);
    },
    onProjectChange: (projectId) => {
      if (sessionCommands.compactionStage) {
        return;
      }
      projectsView.setActiveProjectId(projectId);
      if (!session) {
        setDraftProjectId(projectId);
      }
    },
    onReasoningLevelChange: (level) => {
      if (sessionCommands.compactionStage) {
        return;
      }
      if (!session) {
        setDraftReasoningLevel(level);
        return;
      }
      const modelSelection = modelSelectionForRef(models, currentModelRef, level, modelCatalog?.defaultModelSelection);
      if (modelSelection) {
        updateSessionModel(modelSelection, {
          onError: (error) => sessionCommands.showModelChangeFailed(
            currentModelLabel,
            error,
            level,
          ),
          onSuccess: () => sessionCommands.showModelChanged(currentModelLabel, level),
        });
      }
    },
    onSend: async (attachments, mode) => {
      if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
      const text = chat.draft;
      const swarmMatch = /^\/swarm(?:\s+([\s\S]+))?$/i.exec(text.trim());
      if (swarmMatch && sessionId) {
        const rawArg = swarmMatch[1]?.trim();
        if (!rawArg) {
          openWorkspaceWindow?.({ kind: "swarm", sessionId });
          chat.setDraft("");
          return;
        }
        const newMatch = /^new(?:\s+([\s\S]+))?$/i.exec(rawArg);
        const newObjective = newMatch?.[1]?.trim();
        if (newMatch && !newObjective) {
          openWorkspaceWindow?.({ kind: "swarm", sessionId });
          chat.setDraft("");
          return;
        }
        const forceNew = Boolean(newMatch);
        const objective = newObjective ?? rawArg;
        const client = await getTalosClient({ sessionId });
        if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
        if (!forceNew) {
          const listResponse = await client.swarms.list({ coordinatorSessionId: sessionId });
          if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
          const preferredSwarm =
            listResponse.swarms.find((entry) => isLiveSwarmStatus(entry.status)) ??
            listResponse.swarms[0];
          const canReuse =
            preferredSwarm != null &&
            (preferredSwarm.status === "active" ||
              preferredSwarm.status === "completed" ||
              preferredSwarm.status === "failed" ||
              preferredSwarm.status === "cancelled");
          if (canReuse) {
            const resumed = await resumeSwarm.mutateAsync({
              swarmId: preferredSwarm.swarmId,
              objective,
              dispatchCoordinatorTurn: false,
            });
            if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
            openWorkspaceWindow?.({ kind: "swarm", sessionId, swarmId: resumed.swarm.swarmId });
            chat.setDraft("");
            await chat.sendTurn(
              {},
              buildSwarmResumePrompt(
                resumed.swarm.swarmId,
                objective,
                resumed.standingMembers,
                resumed.swarm.status,
                resumed.resumedSeq,
              ),
            );
            return;
          }
        }
        const clientRequestId =
          typeof globalThis.crypto?.randomUUID === "function"
            ? `swarm_${globalThis.crypto.randomUUID()}`
            : `swarm_${Date.now()}_${Math.random().toString(36).slice(2)}`;
        const response = await client.swarms.start({
          coordinatorSessionId: sessionId,
          clientRequestId,
          title: null,
          objective,
          maxConcurrency: null,
          budget: null,
        });
        if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
        await invalidateSwarm(response.swarm.swarmId);
        openWorkspaceWindow?.({ kind: "swarm", sessionId, swarmId: response.swarm.swarmId });
        chat.setDraft("");
        await chat.sendTurn({}, buildSwarmStartPrompt(response.swarm.swarmId, objective));
        return;
      }
      const prepared = await prepareAutomationMessage(text, mode, nodeId, managedTalo);
      if (ownerRef.current !== owner) throw new DOMException("The message could not be sent.", "AbortError");
      if (prepared.kind === "management") {
        if (!session) throw automationRequestError("chatRequired");
        await automation.command(prepared.command);
        chat.setDraft("");
        return;
      }
      const skillSelection = prepared.skillSelection;
      const fileIds = attachments.map((file) => file.fileId);
      const fileOptions = { ...(fileIds.length > 0 ? { fileIds } : {}), ...(skillSelection ? { skillSelection } : {}) };
      onTurnSubmit?.();
      if (!session) {
        const selectedProject = projectsView.projects.find(
          (entry) => entry.id === selectedProjectId,
        );
        const options = {
          modelSelection: modelSelectionForRef(models, currentModelRef, currentReasoningLevel),
          nodeId,
          project: selectedProject,
          userPermissionMode: draftMode ?? undefined,
          ...fileOptions,
        };
        if (prepared.prompt !== text) await chat.sendTurn(options, prepared.prompt);
        else await chat.sendTurn(options);
        return;
      }
      if (prepared.prompt !== text) await chat.sendTurn(fileOptions, prepared.prompt);
      else await chat.sendTurn(fileOptions);
    },
    defaultPermissionMode,
    permissionMode: session ? session.effectiveMode : draftMode,
    permissionModeDisabled: Boolean(chat.isStreaming || chat.pendingUserAction || updatePermission.isPending),
    projects: projectsView.projects,
    reasoningLevel: currentReasoningLevel,
    selectedModel: currentModel,
    sessionTotalTokens: session?.usage?.tokens.total_tokens,
    showProjectSelector: false,
    // Staged files are checked against the selected model again before sending.
    supportedAttachmentKinds: stageOfflineAttachments && !modelCatalog ? ["image", "file"] : supportedAttachmentKinds(modelCatalog?.agentInput ?? currentModelInfo?.input),
  };

  return {
    boundProject,
    clearConfirmation: {
      clearing: sessionCommands.clearing,
      error: sessionCommands.clearError,
      onCancel: sessionCommands.cancelClear,
      onConfirm: sessionCommands.confirmClear,
      open: sessionCommands.clearConfirmationOpen,
    },
    props,
  };
}

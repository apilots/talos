import { useSessionAutomation } from "@/features/automation";
import { automationRequestError, prepareAutomationMessage } from "@/features/automation";
import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useProductScope } from "@/features/computers";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import type { AppProtocol, ModelListResponse, ModelRef, SessionInfo } from "@talos/sdk-browser";

import {
  modelInfoForRef,
  modelPickerOptions,
  modelRefForKey,
  modelRefKey,
  modelSelectionForRef,
  reasoningLevelForEffort,
  reasoningLevelForModel,
  supportedAttachmentKinds,
  useConfiguredSessionModelSelection,
  useComposerGitContext,
  useUpdateSessionModelMutation,
  type ChatComposerProps,
  type useChatSession,
  type useProjectsView,
} from "@/features/chat";
import { UNBOUND_PROJECT_ID } from "@/shared/types/domain";
import type { ReasoningLevel } from "@/shared/types/ui";
import { useSessionCommands } from "./useSessionCommands";
import { useSessionPermissionMode } from "./useSessionPermissionMode";
import { useSelectedSessionProject } from "./useSelectedSessionProject";

interface UseChatSessionComposerOptions {
  chat: ReturnType<typeof useChatSession>;
  modelCatalog?: ModelListResponse;
  projectsView: ReturnType<typeof useProjectsView>;
  session?: SessionInfo;
  sessionId: string;
  nodeId?: string;
  managedTalo: boolean;
  canSend: boolean;
  stageOfflineAttachments: boolean;
  taloConversation?: boolean;
}

/** Owns session-specific model, project, permission, and command wiring for the Composer. */
export function useChatSessionComposer({
  chat,
  modelCatalog,
  projectsView,
  session,
  sessionId,
  nodeId,
  managedTalo,
  canSend,
  stageOfflineAttachments,
  taloConversation = false,
}: UseChatSessionComposerOptions) {
  const { t } = useTranslation("chat");
  const [stagedGit, setStagedGit] = useState<{ owner: string; placement?: AppProtocol.GitPlacement }>();
  const [draftModel, setDraftModel] = useState<ModelRef>();
  const [draftReasoningLevel, setDraftReasoningLevel] = useState<ReasoningLevel>();
  const [draftProjectId, setDraftProjectId] = useState<string>();
  const { mutate: updateSessionModel } = useUpdateSessionModelMutation(sessionId);
  const activeSessionModelSelection = useConfiguredSessionModelSelection({
    catalog: modelCatalog,
    selection: session?.modelSelection,
    sessionId,
    updateSelection: updateSessionModel,
  });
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
  const permissionMode = useSessionPermissionMode({
    blocked: Boolean(chat.isStreaming || chat.pendingUserAction),
    persistedMode: session?.effectiveMode,
    sessionExists: Boolean(session),
    sessionId,
  });
  const sessionCommands = useSessionCommands({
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

  const git = useComposerGitContext({
    scope,
    nodeId,
    sessionId: session ? sessionId : undefined,
    enabled: Boolean(!managedTalo && !taloConversation && session?.projectId && canSend),
  });
  const gitPlacement = stagedGit?.owner === owner ? stagedGit?.placement : undefined;
  const gitContext = git.error ? undefined : git.data?.checkout;

  const props: ChatComposerProps = {
    nodeId,
    gitSettings: gitContext && !taloConversation && !managedTalo ? {
      context: gitContext, placement: gitPlacement, showCheckout: true,
      disabled: !canSend || Boolean(chat.activeTurnId || chat.pendingUserAction),
      onChange: (placement) => setStagedGit({ owner, placement }),
    } : undefined,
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
    messageQueue: chat.messageQueue,
    models: composerModels,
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
      const modelSelection = modelSelectionForRef(models, modelRef);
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
    onPermissionModeChange: permissionMode.onChange,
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
      const modelSelection = modelSelectionForRef(models, currentModelRef, level);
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
      if (!session) {
        const selectedProject = projectsView.projects.find(
          (entry) => entry.id === selectedProjectId,
        );
        const options = {
          modelSelection: modelSelectionForRef(models, currentModelRef, currentReasoningLevel),
          nodeId,
          project: selectedProject,
          userPermissionMode: permissionMode.value,
          ...fileOptions,
        };
        if (prepared.prompt !== text) await chat.sendTurn(options, prepared.prompt);
        else await chat.sendTurn(options);
        return;
      }
      if (gitPlacement && git.error) throw git.error;
      const options = gitPlacement ? { ...fileOptions, gitPlacement } : fileOptions;
      if (prepared.prompt !== text) await chat.sendTurn(options, prepared.prompt);
      else await chat.sendTurn(options);
      if (gitPlacement) {
        setStagedGit((current) => current?.owner === owner && current.placement === gitPlacement ? undefined : current);
      }
    },
    permissionMode: permissionMode.value,
    permissionModeDisabled: permissionMode.disabled,
    projects: projectsView.projects,
    reasoningLevel: currentReasoningLevel,
    selectedModel: currentModel,
    sessionTotalTokens: session?.usage?.tokens.total_tokens,
    showProjectSelector: false,
    // Staged files are checked against the selected model again before sending.
    supportedAttachmentKinds: stageOfflineAttachments && !modelCatalog ? ["image", "file"] : supportedAttachmentKinds(currentModelInfo),
  };

  return {
    boundProject,
    gitReadError: !managedTalo && !taloConversation && git.error
      ? apiErrorMessage(userVisibleError(git.error, t("gitSettings.readFailed"))) : undefined,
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

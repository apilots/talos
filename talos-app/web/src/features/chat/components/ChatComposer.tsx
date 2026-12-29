import { apiErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AutomationEditDialog } from "@/features/automation/AutomationEditDialog";
import { useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { Panel } from "@/shared/ui/Panel";
import { reasoningLevelForEffort } from "../model-selection";
import { ComposerAttachmentTray } from "./ComposerAttachmentTray";
import { ComposerAttachments } from "./ComposerAttachments";
import { ComposerCompactContext } from "./ComposerCompactContext";
import { ComposerAutomationMode } from "./ComposerAutomationMode";
import { ComposerRunControls } from "./ComposerRunControls";
import { ComposerPermissionModeSelect } from "./ComposerPermissionModeSelect";
import { ComposerProjectContext } from "./ComposerProjectContext";
import { ComposerSuggestionMenu } from "./composer-input/ComposerSuggestionMenu";
import { availableComposerCommands } from "./composer-input/composer-suggestions";
import { useComposerSuggestions } from "./composer-input/useComposerSuggestions";
import { useComposerSuggestionActions } from "./composer-input/useComposerSuggestionActions";
import { useComposerInputHistory } from "./composer-input/useComposerInputHistory";
import type * as Composer from "./ChatComposer.types";
import { useChatComposerAttachmentDraft } from "./useChatComposerAttachmentDraft";
import { useComposerSubmission } from "./useComposerSubmission";
import { WaitingMessages } from "./WaitingMessages";
import { WorktreeWarning } from "./WorktreeWarning";
import { ComposerCommandResponse } from "./command-response";

export function ChatComposer({
  placeholder, draft, initialMode, initialFileIds, onInputChange,
  nodeId, automationCommands, nativeSlashPassthrough, onSwarm, checkingSwarm, onSide, checkingSide, textOnly = false,
  onDraftChange, onSend, onCommand,
  commandResponse, commandStatus, onDismissCommandResponse,
  onCancel, inputHistory,
  disabled, attachmentsDisabled = disabled, submitDisabled, modelSetupRequired,
  defaultPermissionMode, permissionMode = null,
  permissionModeDisabled = false, onPermissionModeChange,
  isStreaming, isCancelling = false,
  contextUsage, sessionTotalTokens,
  agentProviderPicker, models, selectedModel, onModelChange, permissionModes,
  projects, activeProjectId, onProjectChange, onCreateProject,
  reasoningLevel: configuredReasoningLevel, onReasoningLevelChange,
  showProjectSelector = true,
  gitReadError, gitSettings, worktreeRecovery,
  compact = false,
  supportedAttachmentKinds,
  messageQueue, automation, hideAutomationRows = false,
}: Composer.ChatComposerProps) {
  const { t } = useTranslation(["chat", "common", "settings"]);
  const selectionCapabilities = models.find((model) => model.id === selectedModel)?.selectionCapabilities;
  const reasoningLevel = configuredReasoningLevel ?? reasoningLevelForEffort(selectionCapabilities?.default_reasoning_effort ?? null);
  const commandRunning = commandResponse?.kind === "compact" && commandResponse.state === "running";
  const isBusy = Boolean(isStreaming || isCancelling || commandRunning);
  const [cursorIndex, setCursorIndex] = useState(() => draft.length);
  const [isComposing, setIsComposing] = useState(false);
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const modelTriggerRef = useRef<HTMLButtonElement>(null);
  const attachmentDraft = useChatComposerAttachmentDraft({
    nodeId, activeProjectId, initialFileIds, onChange: onInputChange,
    supportedKinds: supportedAttachmentKinds,
  });
  const commandIds = useMemo(
    () => [...availableComposerCommands({
      hasModels: !isBusy && (models.length > 0 && Boolean(onModelChange)),
      hasSessionCommands: Boolean(onCommand) && !isBusy,
    }), ...(onSide ? ["side" as const] : []), ...((automationCommands ?? automation?.commands)?.map((entry) => entry.mode) ?? [])],
    [onSide, isBusy, models.length, onCommand, onModelChange, automation?.commands, automationCommands],
  );
  const composerSuggestions = useComposerSuggestions({
    commands: commandIds,
    cursorIndex,
    enabled: !disabled && !textOnly,
    isComposing, nodeId,
    value: draft,
  });

  const moveCursorToPosition = (nextCursorIndex: number) => {
    const applySelection = () => {
      editorRef.current?.focus();
      editorRef.current?.setSelectionRange(nextCursorIndex, nextCursorIndex);
      setCursorIndex(nextCursorIndex);
    };
    if (typeof window.requestAnimationFrame === "function") {
      window.requestAnimationFrame(applySelection);
      return;
    }
    applySelection();
  };

  const inputHistoryNavigation = useComposerInputHistory({
    disabled,
    inputHistory,
    moveCursorToPosition,
    onDraftChange,
    value: draft,
  });
  const { pendingMode, editMode, canSubmit, submitting, sendError, handleSend, swarmCommand, sideCommand, commandDialog } =
    useComposerSubmission({
      draft, initialMode, onInputChange, onSend, onSwarm, checkingSwarm, onSide, checkingSide, nativeSlashPassthrough,
      disabled, modelSetupRequired, submitDisabled, attachmentDraft, inputHistoryNavigation,
      cancelTrigger: composerSuggestions.cancelCurrentTrigger,
    });
  const suggestionActions = useComposerSuggestionActions({
    draft, nativeSlashPassthrough, modelTriggerRef, moveCursorToPosition, onCommand,
    onSide: () => { void onSide?.("").catch(() => undefined); },
    onAutomationMode: editMode,
    onDraftChange,
    onResetHistory: inputHistoryNavigation.reset,
    session: composerSuggestions,
  });

  return (
    <div className="relative">
      {commandDialog}
      {automation?.editing ? <AutomationEditDialog fallbackFocusRef={editorRef} task={automation.editing} pending={automation.pending} error={automation.error} onClose={() => automation.setEditing(undefined)} onSave={automation.execute} /> : null}
      {!composerSuggestions.open && !modelPickerOpen ? (
        <ComposerCommandResponse
          contextUsage={contextUsage ?? undefined}
          onDismiss={onDismissCommandResponse}
          response={commandResponse}
          sessionTotalTokens={sessionTotalTokens}
          status={commandStatus}
        />
      ) : null}
      {gitReadError ? <p role="status" className="mb-2 text-xs text-danger">{gitReadError}</p> : null}
      {worktreeRecovery ? <WorktreeWarning key={worktreeRecovery.path} {...worktreeRecovery} /> : null}
      <Panel className={cn("overflow-visible rounded-[22px] border-border bg-card p-0 shadow-none", worktreeRecovery && "rounded-t-none")}>
        {messageQueue || automation ? <WaitingMessages controller={messageQueue} automation={automation} hideAutomationRows={hideAutomationRows} /> : null}
        {sideCommand && checkingSide && <p role="status" className="px-5 pt-3 text-xs text-muted">{t("chat:sideChat.unavailable")}</p>}
        {sendError ? <p role="alert" className="px-5 pt-3 text-xs text-danger">{apiErrorMessage(sendError)}</p> : null}
        {showProjectSelector && compact ? <ComposerCompactContext {...{ disabled, isBusy, modelTriggerRef, models, onModelChange, setModelPickerOpen, onReasoningLevelChange, reasoningLevel, selectedModel, onProjectChange, activeProjectId, projects }} /> : null}

        <ComposerAttachmentTray
          disabled={Boolean(attachmentsDisabled)}
          error={attachmentDraft.error}
          items={attachmentDraft.items}
          onRemove={attachmentDraft.remove} onRetry={attachmentDraft.retryRestore}
        />
        <div>
          <textarea
            aria-label={textOnly ? placeholder : t("chat:askTalos")}
            className={cn(
              "[field-sizing:content] max-h-40 w-full resize-none overflow-y-auto border-0 bg-transparent px-4 sm:px-5 text-[14px] leading-[1.6] text-ink outline-none placeholder:text-muted",
              compact ? "min-h-10 py-3" : "min-h-12 py-4",
            )}
            data-smoke="chat-composer-input"
            disabled={disabled}
            onChange={(event) => {
              const nextCursorIndex = event.currentTarget.selectionStart;
              inputHistoryNavigation.reset();
              composerSuggestions.updateTriggerSession(event.currentTarget.value, nextCursorIndex);
              setCursorIndex(nextCursorIndex);
              onDraftChange(event.currentTarget.value);
            }}
            onCompositionEnd={() => setIsComposing(false)}
            onCompositionStart={() => setIsComposing(true)}
            onClick={(event) => setCursorIndex(event.currentTarget.selectionStart)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && (isComposing || event.nativeEvent.isComposing)) return;
              const explicitLocal = (swarmCommand || sideCommand) && event.key === "Enter" && !composerSuggestions.explicitSelection;
              if (!explicitLocal && suggestionActions.handleKeyDown(event)) return;
              if (event.key === "Enter" && !event.shiftKey) {
                event.preventDefault();
                if (!commandRunning) void handleSend();
                return;
              }
              inputHistoryNavigation.handleKeyDown(event);
            }}
            onKeyUp={(event) => setCursorIndex(event.currentTarget.selectionStart)}
            onPaste={attachmentsDisabled ? undefined : attachmentDraft.handlePaste}
            placeholder={placeholder ?? t("chat:askTalos")}
            ref={editorRef}
            rows={1}
            value={draft}
          />
          <ComposerSuggestionMenu
            contextUsage={contextUsage ?? undefined}
            error={composerSuggestions.error}
            loading={composerSuggestions.loading}
            onHover={composerSuggestions.setSelectedIndex}
            onSelect={suggestionActions.selectSuggestion}
            open={composerSuggestions.open}
            selectedIndex={composerSuggestions.selectedIndex}
            suggestions={composerSuggestions.suggestions}
          />
        </div>

        <div className="flex flex-wrap items-center gap-1 px-2 pb-2 pt-1.5 sm:px-3 sm:pb-3">
          {!textOnly && <ComposerAttachments
            onAutomationMode={!disabled && (automationCommands ?? automation?.commands)?.length ? (mode) => { editMode(mode); editorRef.current?.focus(); } : undefined}
            availableFiles={attachmentDraft.availableFiles}
            disabled={Boolean(attachmentsDisabled || submitting)}
            hasMoreAvailable={attachmentDraft.hasMoreAvailable}
            isLoading={attachmentDraft.isLoading}
            isLoadingMore={attachmentDraft.isLoadingMore}
            onLoadAvailable={attachmentDraft.loadAvailable}
            onLoadMoreAvailable={attachmentDraft.loadMoreAvailable}
            onSelect={attachmentDraft.select}
            onUpload={attachmentDraft.upload}
            supportedKinds={supportedAttachmentKinds}
          />}

          <ComposerRunControls
            permissions={!modelSetupRequired && onPermissionModeChange && (
              <ComposerPermissionModeSelect
                defaultMode={disabled ? undefined : defaultPermissionMode}
                disabled={permissionModeDisabled || submitting}
                onChange={onPermissionModeChange}
                modes={permissionModes}
                value={permissionMode}
              />
            )}
            automationMode={pendingMode && <ComposerAutomationMode mode={pendingMode} onClear={() => editMode(undefined)} />}
            {...{
              agentProviderPicker, canSubmit, compact, contextUsage, disabled, isBusy: isBusy && !(sideCommand && onSide), isCancelling,
              modelTriggerRef, onCancel, onModelChange, onReasoningLevelChange, reasoningLevel,
              selectedModel, sessionTotalTokens,
            }}
            models={modelSetupRequired || (compact && showProjectSelector) ? undefined : models}
            onModelPickerOpenChange={setModelPickerOpen}
            onSend={handleSend}
          />
        </div>

        <ComposerProjectContext
          {...{ nodeId, activeProjectId, compact, gitSettings, onCreateProject, onProjectChange, projects, showProjectSelector }}
          gitPlacementBusy={isBusy || submitting}
        />
      </Panel>
    </div>
  );
}

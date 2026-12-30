import { useState } from "react";
import type { AutomationMode } from "@talos/sdk-browser";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import type { ChatComposerProps } from "./ChatComposer.types";
import type { useChatComposerAttachmentDraft } from "./useChatComposerAttachmentDraft";
import type { useComposerInputHistory } from "./composer-input/useComposerInputHistory";
import { SwarmCommandDialog } from "./SwarmCommandDialog";

type SubmissionOptions = Pick<ChatComposerProps,
  "draft" | "initialMode" | "onInputChange" | "onSend" | "onSide" | "checkingSide" | "onSwarm" | "checkingSwarm" |
  "nativeSlashPassthrough" | "disabled" | "modelSetupRequired" | "submitDisabled"
> & {
  attachmentDraft: ReturnType<typeof useChatComposerAttachmentDraft>;
  inputHistoryNavigation: ReturnType<typeof useComposerInputHistory>;
  cancelTrigger: () => void;
};

export function useComposerSubmission({
  draft, initialMode, onInputChange, onSend, onSide, checkingSide, onSwarm, checkingSwarm, nativeSlashPassthrough,
  disabled, modelSetupRequired, submitDisabled, attachmentDraft, inputHistoryNavigation, cancelTrigger,
}: SubmissionOptions) {
  const [pendingMode, setPendingMode] = useState<AutomationMode | undefined>(initialMode);
  const editMode = (mode: AutomationMode | undefined) => {
    if (mode === pendingMode) return;
    onInputChange?.();
    setPendingMode(mode);
  };
  const [sendError, setSendError] = useState<ReturnType<typeof userVisibleError>>();
  const [submitting, setSubmitting] = useState(false);
  const [choosingSwarm, setChoosingSwarm] = useState<string>();
  const swarmCommand = !pendingMode && (onSwarm || checkingSwarm) && /^\/swarm(?:\s|$)/.test(draft);
  const sideCommand = Boolean((onSide || checkingSide) && /^\/side(?:\s|$)/i.test(draft));
  const canSubmit = !submitting && !submitDisabled && (sideCommand
    ? Boolean(onSide) && !checkingSide
    : !(checkingSwarm && swarmCommand) && !modelSetupRequired && attachmentDraft.canSubmit(draft));
  const send = async (choice?: "talos" | "provider") => {
    if (disabled || !canSubmit) return;
    const talosCommand = swarmCommand && !inputHistoryNavigation.fromHistory() && onSwarm;
    if (talosCommand && nativeSlashPassthrough && !choice) {
      setChoosingSwarm(draft);
      return;
    }
    inputHistoryNavigation.reset();
    cancelTrigger();
    setSubmitting(true);
    setSendError(undefined);
    try {
      if (sideCommand && onSide) {
        await onSide(draft.slice("/side".length).trim());
        return;
      }
      if (talosCommand && choice !== "provider") {
        await talosCommand(draft.slice("/swarm".length).trim());
        return;
      }
      await attachmentDraft.submit(draft, (attachments) => onSend(attachments, pendingMode));
      setPendingMode((current) => current === pendingMode ? undefined : current);
    } catch (failure) {
      setSendError(userVisibleError(failure, "The message could not be sent."));
    } finally {
      setSubmitting(false);
    }
  };

  const commandDialog = choosingSwarm === draft && onSwarm && nativeSlashPassthrough ? (
    <SwarmCommandDialog onChoose={choice => {
      setChoosingSwarm(undefined);
      if (choice) void send(choice);
    }} />
  ) : null;

  return {
    pendingMode, editMode, canSubmit, submitting, sendError, swarmCommand, sideCommand, commandDialog,
    handleSend: () => send(),
  };
}

import type { SessionInfo } from "@talos/sdk-browser";
import { useSyncExternalStore, type ReactNode, type Ref } from "react";

import type { ComposerModelOption } from "../model-selection";
import type { ChatComposerProps, ReasoningLevel } from "./ChatComposer.types";
import { ComposerContextUsageIndicator } from "./ComposerContextUsageIndicator";
import { ComposerMoreOptions } from "./ComposerMoreOptions";
import { ComposerModelPicker } from "./ComposerModelPicker";
import { ComposerSubmitButton } from "./ComposerSubmitButton";

interface ComposerRunControlsProps {
  permissions?: ReactNode;
  automationMode?: ReactNode;
  agentProviderPicker?: ReactNode;
  canSubmit: boolean;
  compact: boolean;
  contextUsage?: SessionInfo["usage"]["context"];
  disabled?: boolean;
  isBusy: boolean;
  isCancelling: boolean;
  modelTriggerRef?: Ref<HTMLButtonElement>;
  modelRefresh?: ChatComposerProps["modelRefresh"];
  models?: ComposerModelOption[];
  onCancel?: () => void;
  onModelChange?: (model: string) => void;
  onModelPickerOpenChange?: (open: boolean) => void;
  onReasoningLevelChange?: (level: ReasoningLevel) => void;
  onSend: () => Promise<void>;
  reasoningLevel: ReasoningLevel;
  selectedModel?: string;
  sessionTotalTokens?: number;
}

const narrowQuery = "(width < 640px)";

function subscribeToWidth(update: () => void) {
  const narrowScreen = window.matchMedia?.(narrowQuery);
  narrowScreen?.addEventListener("change", update);
  return () => narrowScreen?.removeEventListener("change", update);
}

export function ComposerRunControls({
  permissions,
  automationMode,
  agentProviderPicker,
  canSubmit,
  compact,
  contextUsage,
  disabled,
  isBusy,
  isCancelling,
  modelTriggerRef,
  modelRefresh,
  models,
  onCancel,
  onModelChange,
  onModelPickerOpenChange,
  onReasoningLevelChange,
  onSend,
  reasoningLevel,
  selectedModel,
  sessionTotalTokens,
}: ComposerRunControlsProps) {
  const narrow = useSyncExternalStore(subscribeToWidth, () => window.matchMedia?.(narrowQuery).matches ?? false);
  const usage = !compact && <ComposerContextUsageIndicator sessionTotalTokens={sessionTotalTokens} usage={contextUsage} />;
  return (
    <>
      {narrow ? <ComposerMoreOptions permissions={permissions} provider={agentProviderPicker} usage={usage} /> : permissions}
      {automationMode}
      <div className="ml-auto flex min-w-0 max-w-full flex-[1_1_14rem] items-center justify-end gap-1 max-sm:basis-28 max-sm:[container-type:inline-size]">
        {!narrow && agentProviderPicker}
        {models ? (
          <ComposerModelPicker
            disabled={Boolean(disabled || isBusy)}
            models={models}
            modelRefresh={modelRefresh}
            onModelChange={onModelChange}
            onReasoningLevelChange={onReasoningLevelChange}
            onOpenChange={onModelPickerOpenChange}
            modelTriggerRef={modelTriggerRef}
            reasoningLevel={reasoningLevel}
            selectedModel={selectedModel}
          />
        ) : null}
        {!narrow && usage}
        <ComposerSubmitButton
          canSubmit={canSubmit}
          disabled={disabled}
          isBusy={isBusy}
          isCancelling={isCancelling}
          onCancel={onCancel}
          onSend={onSend}
        />
      </div>
    </>
  );
}

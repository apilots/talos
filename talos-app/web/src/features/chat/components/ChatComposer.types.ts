import type {
  AgentUserInput,
  FileInfo,
  MessageQueue,
  UserPermissionMode,
} from "@talos/sdk-browser";

import type {
  ProjectView,
  ReasoningLevel,
  SessionInputHistory,
} from "@/shared/types/ui";
import type { ComposerSessionCommandId } from "./composer-input/composer-suggestions";
import type { ComposerAttachmentKind } from "./useComposerAttachments";
import type { ComposerGitSettingsProps } from "./ComposerGitSettings";
import type { ComposerModelOption } from "../model-selection";
import type {
  ComposerCommandResponseState,
  ComposerStatusSnapshot,
} from "./command-response";

export type { ReasoningLevel };

export interface MessageQueueController {
  activeTurnId?: string;
  canSteer?: boolean;
  canStart?: boolean;
  error?: string;
  queue?: MessageQueue;
  delete: (messageId: string) => Promise<unknown>;
  reorder: (messageIds: string[]) => Promise<unknown>;
  start: (messageId?: string) => Promise<unknown>;
  steer: (messageId: string, turnId: string) => Promise<unknown>;
  update: (messageId: string, input: AgentUserInput) => Promise<unknown>;
}

export interface ChatComposerProps {
  placeholder?: string;
  inputLabel?: string;
  onSide?: (question: string) => Promise<void>;
  checkingSide?: boolean;
  onSwarm?: (objective: string) => Promise<void>;
  checkingSwarm?: boolean;
  nativeSlashPassthrough?: boolean;
  nodeId?: string;
  draft: string;
  initialFileIds?: string[];
  initialMode?: import("@talos/sdk-browser").AutomationMode;
  onInputChange?: () => void;
  automationCommands?: import("@talos/sdk-browser").AppProtocol.AutomationCommandDescriptor[];
  onDraftChange: (value: string) => void;
  automation?: import("@/features/automation/useSessionAutomation").SessionAutomationController;
  hideAutomationRows?: boolean;
  onSend: (attachments: Pick<FileInfo, "fileId">[], mode?: import("@talos/sdk-browser").AutomationMode) => Promise<void> | void;
  onCommand?: (command: ComposerSessionCommandId) => Promise<void> | void;
  commandResponse?: ComposerCommandResponseState;
  commandStatus?: ComposerStatusSnapshot;
  onDismissCommandResponse?: () => void;
  onCancel?: () => void;
  inputHistory?: SessionInputHistory;
  disabled?: boolean;
  attachmentsDisabled?: boolean;
  submitDisabled?: boolean;
  modelSetupRequired?: boolean;
  defaultPermissionMode?: UserPermissionMode;
  permissionMode?: UserPermissionMode | null;
  permissionModeDisabled?: boolean;
  onPermissionModeChange?: (mode: UserPermissionMode | null) => void;
  isStreaming?: boolean;
  isCancelling?: boolean;
  contextUsage?: import("@talos/sdk-browser").SessionInfo["usage"]["context"];
  sessionTotalTokens?: number;
  modelRefresh?: { run: () => void; pending: boolean; error: Error | null };
  agentProviderPicker?: import("react").ReactNode;
  models: ComposerModelOption[];
  permissionModes?: UserPermissionMode[];
  selectedModel?: string;
  onModelChange?: (model: string) => void;
  projects: ProjectView[];
  activeProjectId: string;
  onProjectChange: (projectId: string) => void;
  onCreateProject?: (input: string | { directory: string; name?: string }) => Promise<void>;
  reasoningLevel?: ReasoningLevel;
  onReasoningLevelChange?: (level: ReasoningLevel) => void;
  showProjectSelector?: boolean;
  worktreeRecovery?: import("./WorktreeWarning").WorktreeRecovery;
  gitReadError?: string;
  gitSettings?: ComposerGitSettingsProps;
  compact?: boolean;
  supportedAttachmentKinds?: ComposerAttachmentKind[];
  messageQueue?: MessageQueueController;
}

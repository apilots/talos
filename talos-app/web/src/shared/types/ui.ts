import type { ProjectStatus } from "@talos/sdk-core";
import type {
  ContextCompactionMetrics,
  ContextCompactionOutcome,
  ContextCompactionStage,
  ContextCompactionTrigger,
  AgentRunMetrics,
  PendingUserAction,
  TalosContentItem,
  TalosToolProgressKind,
} from "./protocol";

export type ReasoningLevel = "none" | "light" | "medium" | "high" | "extra_high" | "max";
export type SessionUiStatus = "running" | "done" | "error";

export interface ProjectView {
  nodeId?: string;
  id: string;
  name: string;
  directory?: string | null;
  status?: ProjectStatus | null;
  createdAt: number;
  updatedAt: number;
  origin?: "default" | "server";
  sessionCount?: number;
}

export type ChatToolStatus =
  | "queued"
  | "running"
  | "waiting_dynamic_input"
  | "done"
  | "error"
  | "cancelled";

type StreamConnectionState =
  | "idle"
  | "awaiting"
  | "streaming"
  | "detached"
  | "reconnecting"
  | "cancelling";

export interface ChatUserInput {
  /** Explicit Skill selected on this Input; not an execution/object binding. */
  activationMode?: import("@talos/sdk-browser").AutomationMode;
  text: string;
  fileIds: string[];
  /** Observed canonical User message time in Unix seconds, never enqueue time. */
  createdAt?: number;
}

export type ChatRenderBlock =
  | {
      id: string;
      kind: "notice";
      notice: import("@talos/sdk-core").AppProtocol.AgentSystemNotice;
      live?: false;
    }
  | {
      id: string;
      /** Stable React list key, scroll anchor key, and entry-animation key across optimistic -> ACK -> live -> history. */
      rowKey?: string;
      /** True only when entry animation was earned by explicit local submission or first live event (never inferred from timestamps). */
      animateEntry?: boolean;
      kind: "user";
      turnId?: string;
      messageId?: string;
      activationMode?: import("@talos/sdk-browser").AutomationMode;
      automationOrigin?: import("@talos/sdk-browser").AutomationTurnOrigin;
      createdAt?: number;
      text: string;
      fileIds: string[];
      live?: boolean;
    }
  | {
      id: string;
      kind: "assistant" | "thinking" | "system";
      text: string;
      live?: boolean;
    }
  | {
      id: string;
      kind: "status";
      variant: "thinking" | "reconnecting" | "cancelling";
      title: string;
      detail: string;
      live?: boolean;
    }
  | {
      id: string;
      kind: "tool";
      callId: string;
      toolName: string;
      arguments: unknown;
      status: ChatToolStatus;
      output?: string;
      contentItems?: TalosContentItem[];
      progress: Array<{ kind: TalosToolProgressKind; message: string }>;
      prompt?: string;
      timingMs?: number | null;
      live?: boolean;
    }
  | {
      id: string;
      kind: "timeline";
      completedTurnId?: string;
      items: ChatTimelineItem[];
      metrics?: ChatTurnMetrics | null;
      error?: import("@talos/sdk-browser").AppProtocol.ApiError;
      live?: boolean;
    };

export type ChatTurnMetrics = AgentRunMetrics & {
  state: "running" | "completed" | "failed";
};

export type ChatTimelinePhase =
  | "input"
  | "thinking"
  | "pending"
  | "commentary"
  | "final_answer"
  | "acting"
  | "system";

type ChatTimelineStatus =
  | "queued"
  | "running"
  | "waitingForInput"
  | "completed"
  | "failed"
  | "cancelled";

type ChatTimelineKind =
  | "user_input"
  | "reasoning"
  | "assistant_text"
  | "execution_summary"
  | "system_notice"
  | "context_compaction"
  | "tool_call";

export type ChatTimelineItem =
  | {
      itemId: string;
      sourceItemId?: string;
      kind: Exclude<ChatTimelineKind, "tool_call" | "context_compaction">;
      phase: ChatTimelinePhase;
      status: ChatTimelineStatus;
      title?: string | null;
      text: string;
      replayFinalAnswer?: boolean;
      notice?: import("@talos/sdk-core").AppProtocol.AgentSystemNotice;
      startedAtMs: number;
      completedAtMs?: number | null;
    }
  | {
      itemId: string;
      sourceItemId?: string;
      kind: "context_compaction";
      phase: ChatTimelinePhase;
      status: ChatTimelineStatus;
      title?: string | null;
      text: string;
      replayFinalAnswer?: boolean;
      trigger: ContextCompactionTrigger;
      stage: ContextCompactionStage;
      outcome?: ContextCompactionOutcome | null;
      metrics?: ContextCompactionMetrics | null;
      startedAtMs: number;
      completedAtMs?: number | null;
    }
  | {
      itemId: string;
      sourceItemId?: string;
      kind: "tool_call";
      phase: ChatTimelinePhase;
      status: ChatTimelineStatus;
      title?: string | null;
      callId: string;
      toolName: string;
      arguments: unknown;
      output?: string;
      contentItems?: TalosContentItem[];
      executionMetrics?: import("@talos/sdk-core").AppProtocol.ToolExecutionMetrics | null;
      isError?: boolean;
      progress: Array<{ kind: TalosToolProgressKind; message: string }>;
      prompt?: string;
      startedAtMs: number;
      completedAtMs?: number | null;
    };

type PendingInputPhase = "local" | "accepted" | "completed";

export interface RowIdentityEntry {
  /** Stable React list key, scroll anchor key, and entry-animation key. */
  rowKey: string;
  clientMessageId?: string;
  clientRequestId?: string;
  messageId?: string;
  turnId?: string;
  visible: boolean;
  /** Earned strictly by explicit local submission or first live event, never inferred from timestamps. */
  entryMotionEarned: boolean;
  /** True once entry motion has been consumed so a row animates at most once. */
  entryMotionConsumed: boolean;
}

export interface RowIdentityLedger {
  byRowKey: Record<string, RowIdentityEntry>;
  byClientMessageId: Record<string, string>;
  byClientRequestId: Record<string, string>;
  byMessageId: Record<string, string>;
}

export interface PendingInput extends ChatUserInput {
  clientMessageId: string;
  clientRequestId?: string;
  serverMessageId?: string;
  rowKey?: string;
  phase: PendingInputPhase;
}

export interface SessionInputHistoryItem {
  messageId: string;
  itemIndex: number;
  text: string;
  fileIds: string[];
}

export interface SessionInputHistory {
  committed: SessionInputHistoryItem[];
  pendingInput?: PendingInput;
}

export interface StreamSessionState {
  isStreaming: boolean;
  historyGeneration?: number;
  connectionState?: StreamConnectionState;
  observationConnected?: boolean;
  lastEventId?: string;
  lastEventSeq?: number;
  lastSequence?: number;
  activeTurnId?: string;
  automationInput?: import("@talos/sdk-browser").AutomationInputOrigin | null;
  pendingAutomationInputs?: Record<string, import("@talos/sdk-browser").AutomationInputOrigin>;
  pendingPlacementNotices?: import("@talos/sdk-browser").TimelineEvent[];
  activeMessageId?: string;
  reconnectAttempt?: number;
  showReconnectControls?: boolean;
  activeInput?: ChatUserInput;
  activeClientMessageId?: string;
  activeClientRequestId?: string;
  rowIdentities?: RowIdentityLedger;
  blocks: ChatRenderBlock[];
  pendingInput?: PendingInput;
  pendingUserAction?: PendingUserAction;
  turnMetrics?: ChatTurnMetrics;
  error?: import("@talos/sdk-browser").AppProtocol.ApiError;
}

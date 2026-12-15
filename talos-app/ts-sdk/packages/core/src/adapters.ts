import {
  ErrorCode,
  type ApiError, type AutomationRequestReason, type BrowserCapabilityOperation, type BrowserCapabilityReason,
  type ApiResponse,
  type ManagedWorkerResponse,
  type TimelineEvent,
  type ErrorCode as ErrorCodeType,
  type SessionOwnerKind,
} from "./generated/app-protocol";

export type HttpMethod = "GET" | "POST" | "PATCH" | "DELETE" | "PUT";

export interface FileUploadProgress {
  loadedBytes: number;
  totalBytes: number | null;
}

export interface FileUploadOptions {
  signal?: AbortSignal;
  onProgress?: (progress: FileUploadProgress) => void;
}

export interface HttpRequestOptions {
  method?: HttpMethod;
  body?: string | FormData;
  headers?: Record<string, string>;
  signal?: AbortSignal;
  onUploadProgress?: (progress: FileUploadProgress) => void;
}

export interface StreamRequestOptions extends HttpRequestOptions {
  signal?: AbortSignal;
  onOpen?: () => void;
}

export interface HttpAdapter {
  request<T>(url: string, options?: HttpRequestOptions): Promise<T>;
}

export interface StreamAdapter {
  stream(
    url: string,
    options: StreamRequestOptions,
    onMessage: (data: string, event?: string) => void,
    onError?: (error: Error) => void,
  ): Promise<void>;
}

export interface TalosHttpErrorPayload {
  status: number;
  statusText: string;
  body: string;
  url: string;
  method: string;
}

const ERROR_CODE_VALUES = new Set<string>(Object.values(ErrorCode));

export class TalosHttpError extends Error {
  public readonly status: number;
  public readonly statusText: string;
  public readonly body: string;
  public readonly url: string;
  public readonly method: string;

  constructor(payload: TalosHttpErrorPayload) {
    super(`Request failed with ${payload.status} ${payload.statusText}`);
    this.name = "TalosHttpError";
    this.status = payload.status;
    this.statusText = payload.statusText;
    this.body = payload.body;
    this.url = payload.url;
    this.method = payload.method;
  }
}

/** Carry a typed failure; untrusted transport payloads must pass decodeApiError first. */
export class TalosApiError extends Error {
  public readonly code: ErrorCodeType;
  public readonly apiError: ApiError;

  constructor(error: ApiError, options?: ErrorOptions) {
    super(error.message, options);
    this.name = "TalosApiError";
    this.code = error.code;
    this.apiError = error;
  }
}

/** Decode transport JSON without exposing parser excerpts in the public failure. */
export function parseTalosJson(text: string): unknown {
  try {
    return JSON.parse(text) as unknown;
  } catch (cause) {
    throw new TalosApiError({
      code: ErrorCode.InternalError,
      message: "The backend returned invalid JSON.",
      localization: null,
    }, { cause });
  }
}

export function parseTalosApiErrorBody(body: string): ApiError | null {
  let value: unknown;
  try {
    value = JSON.parse(body) as unknown;
  } catch {
    return null;
  }
  if (!value || typeof value !== "object") {
    return null;
  }
  const candidate = value as Record<string, unknown>;
  if (candidate.status !== "error") {
    return null;
  }
  return decodeApiError(candidate.error);
}

export function unwrapTalosApiResponse<T>(value: unknown): T {
  if (!value || typeof value !== "object") {
    throw new Error("Invalid Talos API response.");
  }
  const candidate = value as Record<string, unknown>;
  const response = candidate as ApiResponse<T>;
  if (response.status === "success") {
    return response.data;
  }
  if (response.status === "error") {
    throw new TalosApiError(decodeApiError(response.error));
  }
  throw new Error("Invalid Talos API response.");
}

/** Validate the shared public failure at transport and event ingress. */
export function decodeManagedWorkerResponse(response: ManagedWorkerResponse): ManagedWorkerResponse {
  if (response.instance?.error != null) {
    return { ...response, instance: { ...response.instance, error: decodeApiError(response.instance.error) } };
  }
  return response;
}

export function decodeApiError(value: unknown): ApiError {
  if (!value || typeof value !== "object") {
    throw new Error("Invalid Talos API response.");
  }
  const error = value as Record<string, unknown>;
  if (
    typeof error.code !== "string" ||
    !ERROR_CODE_VALUES.has(error.code) ||
    typeof error.message !== "string" ||
    error.message.trim().length === 0 ||
    [...error.message].length > 4096 ||
    !("localization" in error) ||
    Object.keys(error).some((key) => !["code", "message", "localization"].includes(key))
  ) {
    throw new Error("Invalid Talos API response.");
  }
  let localization: ApiError["localization"] = null;
  if (error.localization !== null) {
    if (!error.localization || typeof error.localization !== "object") {
      throw new Error("Invalid Talos API response.");
    }
    const descriptor = error.localization as Record<string, unknown>;
    switch (descriptor.type) {
      case "automationRequest": {
        const codes: Record<AutomationRequestReason, ErrorCodeType> = {
          selectedModeManagementConflict: ErrorCode.Conflict,
          selectedModeConflict: ErrorCode.Conflict,
          computerRequired: ErrorCode.InvalidRequest,
          chatRequired: ErrorCode.InvalidRequest,
          taskNotFound: ErrorCode.ResourceNotFound,
          goalNotFound: ErrorCode.ResourceNotFound,
          systemSkillUnavailable: ErrorCode.ResourceNotFound,
        };
        const reason = descriptor.reason;
        if (typeof reason !== "string" || !Object.hasOwn(codes, reason) ||
            Object.keys(descriptor).length !== 2 || error.code !== codes[reason as AutomationRequestReason]) {
          throw new Error("Invalid Talos API response.");
        }
        localization = { type: "automationRequest", reason: reason as AutomationRequestReason };
        break;
      }
      case "computerDeletionActive":
      case "computerRegistrationRemoved":
      case "computerDeletionUnverified": {
        const codes = { computerDeletionActive: ErrorCode.ActiveTurnRunning, computerRegistrationRemoved: ErrorCode.ResourceExpired, computerDeletionUnverified: ErrorCode.ServiceUnavailable };
        if (error.code !== codes[descriptor.type] || Object.keys(descriptor).length !== 1) throw new Error("Invalid Talos API response.");
        localization = { type: descriptor.type };
        break;
      }
      case "browserCapabilityUnavailable": {
        const { operation, reason } = descriptor;
        if (error.code !== ErrorCode.InvalidRequest || Object.keys(descriptor).length !== 3 ||
            typeof operation !== "string" || !["remoteDesktop", "takeControl", "releaseControl", "openLocal"].includes(operation) ||
            typeof reason !== "string" || !["nativeHost", "notBundled", "hostPolicy", "unsupportedVersion", "clientMismatch"].includes(reason)) throw new Error("Invalid Talos API response.");
        localization = { type: "browserCapabilityUnavailable", operation: operation as BrowserCapabilityOperation, reason: reason as BrowserCapabilityReason };
        break;
      }
      case "modelNotConfigured": {
        const { provider, model } = descriptor;
        if (typeof provider !== "string" || typeof model !== "string" ||
            !provider.trim() || !model.trim() || [...provider].length > 256 || [...model].length > 256 ||
            error.code !== ErrorCode.ProviderUnavailable) {
          throw new Error("Invalid Talos API response.");
        }
        localization = { type: "modelNotConfigured", provider, model };
        break;
      }
      case "attachmentCountExceeded": {
        const { limit, actual } = descriptor;
        if (typeof limit !== "number" || typeof actual !== "number" ||
            !Number.isSafeInteger(limit) || !Number.isSafeInteger(actual) || limit < 0 || actual <= limit ||
            error.code !== ErrorCode.AttachmentLimitExceeded) {
          throw new Error("Invalid Talos API response.");
        }
        localization = { type: "attachmentCountExceeded", limit, actual };
        break;
      }
      case "sessionHeld": {
        const { sessionId, ownerKind, pid, host, since } = descriptor;
        const kinds = ["tui", "exec", "cli", "server", "desktop", "unknown"];
        if (error.code !== ErrorCode.SessionHeld || typeof sessionId !== "string" || !sessionId.trim() ||
            [...sessionId].length > 256 || typeof ownerKind !== "string" || !kinds.includes(ownerKind) ||
            typeof pid !== "number" || !Number.isSafeInteger(pid) || pid < 0 ||
            typeof host !== "string" || [...host].length > 256 ||
            typeof since !== "string" || [...since].length > 256) {
          throw new Error("Invalid Talos API response.");
        }
        localization = {
          type: "sessionHeld",
          sessionId,
          ownerKind: ownerKind as SessionOwnerKind,
          pid,
          host,
          since,
        };
        break;
      }
      default:
        throw new Error("Invalid Talos API response.");
    }
  }
  return {
    code: error.code as ErrorCodeType,
    message: error.message,
    localization,
  };
}

/** Validate terminal errors identically for live transport and replay consumers. */
export function parseTimelineEvent(value: unknown): TimelineEvent {
  const record = value as TimelineEvent | null;
  if (!record?.event?.data?.identity || !["agent", "systemNotice"].includes(record.event.type)) {
    throw new Error("Invalid Talos timeline event.");
  }
  if (record.event.type === "systemNotice") {
    validateSystemNotice(record.event.data.notice);
    return record;
  }
  const payload = record.event.data.payload;
  if (!payload || typeof payload.type !== "string") throw new Error("Invalid Talos Agent event.");
  if (payload.type === "turnFailed") {
    const data = payload.data;
    if (!data || typeof data.retryable !== "boolean") {
      throw new Error("Invalid Talos terminal failure.");
    }
    decodeApiError(data.error);
  }
  if (payload.type === "messageBlockStarted" || payload.type === "messageBlockCompleted") {
    if (payload.data.block.content.type === "systemNotice") validateSystemNotice(payload.data.block.content.data);
  }
  if (payload.type === "messageStarted" || payload.type === "messageCompleted" || payload.type === "messageSnapshot") {
    const message = payload.type === "messageStarted" ? payload.data.message : payload.data;
    for (const block of message.blocks) {
      if (block.content.type === "systemNotice") validateSystemNotice(block.content.data);
    }
  }
  return record;
}

const gitPlacementActions: Record<import("./generated/app-protocol").GitPlacementAction, true> = {
  branch: true, worktree: true, bind: true, remove: true, checkout: true,
};

const swarmCardStatuses: Record<import("./generated/app-protocol").SwarmStatus, true> = {
  pendingConfirmation: true,
  active: true,
  completed: true,
  cancelled: true,
  failed: true,
};

function validateSystemNotice(notice: import("./generated/app-protocol").AgentSystemNotice): void {
  if (!notice || !["info", "warning", "error"].includes(notice.level)) throw new Error("Invalid Talos notice level.");
  if (notice.content?.type === "error") {
    decodeApiError(notice.content.data);
  } else if (notice.content?.type === "promptWarning") {
    const data = notice.content.data;
    const warning = data?.warning;
    const validCount = (value: number) => Number.isInteger(value) && value >= 0 && value <= 0xffff_ffff;
    const validFile = warning && "file" in warning && ["agents", "soul", "identity", "user", "heartbeat"].includes(warning.file);
    const validWarning = warning && (
      ((warning.type === "bootstrapFileMissing" || warning.type === "bootstrapFileDropped") && validFile)
      || (warning.type === "bootstrapFileTruncated" && validFile && validCount(warning.injectedChars) && validCount(warning.rawChars))
      || (warning.type === "dynamicSectionsDropped" && validCount(warning.count))
    );
    if (typeof data?.message !== "string" || !validWarning) throw new Error("Invalid Talos prompt warning.");
  } else if (notice.content?.type === "gitPlacement") {
    const data = notice.content.data;
    const status = data?.status;
    if (typeof data?.operationId !== "string" || typeof data.action !== "string" || !Object.hasOwn(gitPlacementActions, data.action) || !status) {
      throw new Error("Invalid Talos Git placement notice.");
    }
    if (status.kind === "failed") {
      decodeApiError(status.error);
    } else if (status.kind !== "started" && (
      status.kind !== "succeeded" || typeof status.branch !== "string" ||
      !(status.checkout === null || typeof status.checkout === "string")
    )) {
      throw new Error("Invalid Talos Git placement status.");
    }
  } else if (notice.content?.type === "swarmCard") {
    const data = notice.content.data;
    const isCount = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
    if (
      !data
      || typeof data !== "object"
      || typeof data.swarmId !== "string"
      || typeof data.title !== "string"
      || typeof data.objective !== "string"
      || typeof data.status !== "string"
      || !Object.hasOwn(swarmCardStatuses, data.status)
      || typeof data.planConfirmed !== "boolean"
      || !isCount(data.memberCount)
      || !isCount(data.workingCount)
      || !isCount(data.waitingCount)
      || !isCount(data.pausedApprovalCount)
      || !isCount(data.latestSeq)
      || (data.summary !== undefined && data.summary !== null && typeof data.summary !== "string")
    ) {
      throw new Error("Invalid Talos Swarm card notice.");
    }
  } else if (notice.content?.type !== "text" || typeof notice.content.data !== "string") {
    throw new Error("Invalid Talos notice content.");
  }
}

/** Binary desktop media lifecycle; rendering and reconnect UX remain client-owned. */
export interface DesktopStreamAdapter {
  connect(grant: import("./types").DesktopViewGrant): WebSocket;
}

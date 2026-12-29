import type { AppProtocol } from "@talos/sdk-core";

type ParamGuard = (params: unknown) => boolean;
// The host owns enrollment and credential delivery.
export type DesktopRendererMethod = Exclude<
  AppProtocol.ClientMethod,
  "initialize" | "computer/local" | "computer/create" | "computer/rotateCredential"
>;

const mcpDefinitionRef = (value: unknown) => isRecord(value) && value.type === "plugin" && typeof value.installId === "string";
const mcpCredentials = (value: unknown) => isRecord(value) && isRecord(value.authentication) && (value.authentication.type === "none" || value.authentication.type === "bearer" || (value.authentication.type === "header" && typeof value.authentication.name === "string")) && (value.token === undefined || value.token === null || typeof value.token === "string") && [value.env, value.headers].every((map) => map === undefined || map === null || (isRecord(map) && Object.values(map).every((entry) => typeof entry === "string")));
const browserParams = (params:unknown) => isRecord(params) && typeof params.nodeId === "string" && isRecord(params.operation) && ["read","selectTarget","connect","disconnect","pause","resume","openLocal","takeControl","releaseControl"].includes(String(params.operation.kind));
const desktopOpenParams = (params:unknown) => isRecord(params) && ["nodeId","targetId","viewerId","generation"].every(key=>typeof params[key] === "string") && (
  params.inputMode==="readOnly" ? params.controllerId===null && params.inputEpoch===null :
  params.inputMode==="control" && typeof params.controllerId==="string" && Number.isSafeInteger(params.inputEpoch) && Number(params.inputEpoch)>=0
);
const emptyParams = (params: unknown) => isRecord(params);
const sessionParams = (params: unknown) => hasString(params, "sessionId");
const projectParams = (params: unknown) => hasString(params, "project_id");
const gitCheckoutParams = (params: unknown) => {
  if (!isRecord(params) || !isRecord(params.source)) return false;
  const source = params.source;
  return (source.kind === "project" && hasString(source, "projectId"))
    || (source.kind === "session" && hasString(source, "sessionId"));
};
const gitWorktreeManageParams = (params: unknown) => {
  if (!isRecord(params) || typeof params.sessionId !== "string" || !params.sessionId.trim()) return false;
  if (Object.keys(params).some((key) => !["action", "sessionId", "checkout"].includes(key))) return false;
  const { action, checkout } = params;
  if (action === "rebind") return typeof checkout === "string" && Boolean(checkout.trim());
  return (action === "status" || action === "list" || action === "unbind") && checkout === undefined;
};
const fsDirectoryReadParams = (params: unknown) =>
  isRecord(params) && (params.path == null || typeof params.path === "string");
const fsDirectoryCreateParams = (params: unknown) =>
  hasString(params, "parent") && hasString(params, "name");
const fileUploadParams = (params: unknown) =>
  isRecord(params) && isRecord(params.request) && typeof params.dataBase64 === "string";
const fileIdParams = (params: unknown) => hasString(params, "fileId");
const listPageParams = (params: Record<string, unknown>) =>
  [params.sessionId, params.cursor].every((value) => value == null || typeof value === "string") &&
  (params.limit == null || (typeof params.limit === "number" && Number.isInteger(params.limit) && params.limit >= 0 && params.limit <= 0xffffffff));
const artifactListParams = (params: unknown) => isRecord(params) && listPageParams(params) &&
  (params.projectId == null || typeof params.projectId === "string") &&
  (params.withoutProject === undefined || typeof params.withoutProject === "boolean");
const fileListParams = (params: unknown) => isRecord(params) && listPageParams(params) &&
  (params.scope == null || (isRecord(params.scope) && (params.scope.type === "personal" || (params.scope.type === "project" && hasString(params.scope, "projectId"))))) &&
  (params.tags == null || stringArray(params.tags));
const configGetParams = (params: unknown) =>
  isRecord(params) && (
    params.path === "llm"
    || params.path === "agentProviders"
    || params.path === "webSearch"
    || params.path === "sessionMessageSendPolicy"
    || params.path === "browser"
    || params.path === "git"
    || params.path === "worktree"
  );
const configWriteParams = (params: unknown) => {
  if (!isRecord(params) || !isRecord(params.value)) return false;
  const { type, value } = params.value;
  if (type === "agentProviders") {
    return isRecord(value) && isAgentProviderKind(value.providerKind) &&
      (value.defaults === null || isRecord(value.defaults));
  }
  if (type === "sessionMessageSendPolicy") return value === "queue" || value === "steer";
  return (
    type === "llm"
    || type === "webSearch"
    || type === "browser"
    || type === "git"
    || type === "worktree"
  ) && isRecord(value);
};
const gitWorktreeInventoryRemoveParams = (params: unknown) =>
  isRecord(params)
  && typeof params.checkout === "string"
  && Boolean(params.checkout.trim())
  && (params.mergedInto === undefined || params.mergedInto === null || typeof params.mergedInto === "string");
const authLoginStartParams = (params: unknown) =>
  isRecord(params) &&
  hasString(params, "client_name") &&
  typeof params.client_kind === "string" &&
  ["web", "desktop", "tui", "cli"].includes(params.client_kind);
const authLoginSessionParams = (params: unknown) => isRecord(params) && hasString(params, "login_id");
const skillSelector = (selector: unknown) =>
  isRecord(selector) &&
  (selector.name === undefined || typeof selector.name === "string") &&
  (selector.path === undefined || typeof selector.path === "string") &&
  (typeof selector.name === "string" || typeof selector.path === "string");
const skillSelectorParams = (params: unknown) => isRecord(params) && skillSelector(params.selector);
const stringArray = (value: unknown) =>
  Array.isArray(value) && value.every((item) => typeof item === "string");
const marketplaceSourceInput = (source: unknown) =>
  isRecord(source) &&
  ((source.kind === "git" &&
    typeof source.url === "string" &&
    typeof source.reference === "string" &&
    stringArray(source.sparse_paths)) ||
    (source.kind === "local_folder" &&
      typeof source.path === "string" &&
      stringArray(source.sparse_paths)));
const pluginSourceAddParams = (params: unknown) =>
  isRecord(params) &&
  marketplaceSourceInput(params.source) &&
  (params.refresh === undefined || typeof params.refresh === "boolean");
const pluginSourceIdParams = (params: unknown) => isRecord(params) && hasString(params, "source_id");
const pluginReadParams = (params: unknown) => isRecord(params) && hasString(params, "plugin_id");
const pluginSearchParams = (params: unknown) =>
  isRecord(params) &&
  (params.query === null || typeof params.query === "string") &&
  (params.source_id === null || typeof params.source_id === "string") &&
  (params.kind === null || (typeof params.kind === "string" && ["skill", "mcp_server", "package", "feature"].includes(params.kind))) &&
  (params.status === null ||
    (typeof params.status === "string" && ["any", "not_installed", "installed", "update_available", "conflict"].includes(params.status))) &&
  (typeof params.refresh === "string" && ["cache_only", "refresh_stale", "force_refresh"].includes(params.refresh)) &&
  (params.limit === null || typeof params.limit === "number");
const pluginKind = (value: unknown) =>
  value === null || value === undefined || (typeof value === "string" && ["skill", "mcp_server", "package", "feature"].includes(value));
const pluginListParams = (params: unknown) =>
  isRecord(params) &&
  pluginKind(params.kind) &&
  (params.status === null ||
    params.status === undefined ||
    (typeof params.status === "string" && ["installed", "disabled", "update_available", "source_missing", "conflict"].includes(params.status))) &&
  (params.source_id === null || params.source_id === undefined || typeof params.source_id === "string") &&
  typeof params.include_disabled === "boolean";
const pluginInstallParams = (params: unknown) => {
  if (!isRecord(params) || !isRecord(params.target) ||
      !(params.enable === null || params.enable === undefined || typeof params.enable === "boolean") ||
      !["reject", "replace"].includes(String(params.conflict_policy))) return false;
  const target = params.target;
  if (target.kind === "plugin") return typeof target.plugin_id === "string" &&
    (target.expected_source_commit === null || target.expected_source_commit === undefined || typeof target.expected_source_commit === "string");
  if (target.kind !== "manual_mcp_server" || !isRecord(target.server)) return false;
  const server = target.server;
  return typeof server.name === "string" && isRecord(server.transport) &&
    ((server.transport.type === "stdio" && typeof server.transport.command === "string") ||
     (server.transport.type === "streamable_http" && typeof server.transport.url === "string"));
};
const pluginInstallIdParams = (params: unknown) => isRecord(params) && hasString(params, "install_id");
const pluginUpdateParams = (params: unknown) =>
  isRecord(params) &&
  hasString(params, "install_id") &&
  (params.expected_source_commit === null ||
    params.expected_source_commit === undefined ||
    typeof params.expected_source_commit === "string") &&
  ["reject_local_changes", "replace_local_changes"].includes(String(params.conflict_policy));
const onlyKeys = (params: Record<string, unknown>, ...keys: string[]) =>
  Object.keys(params).every((key) => keys.includes(key));
const nonBlank = (value: unknown) => typeof value === "string" && value.trim().length > 0;
const revision = (value: unknown) => Number.isSafeInteger(value) && Number(value) >= 0;
const agentRefParams = (value: unknown) => isRecord(value) && onlyKeys(value, "nodeId", "agentId") &&
  nonBlank(value.nodeId) && nonBlank(value.agentId);
const agentListParams = (params: unknown) => isRecord(params) &&
  (params.teamId == null || nonBlank(params.teamId)) &&
  [params.agentId, params.nodeId, params.query, params.cursor].every((value) => value === undefined || value === null || typeof value === "string") &&
  (params.limit === undefined || params.limit === null || (typeof params.limit === "number" && Number.isInteger(params.limit) && params.limit >= 0 && params.limit <= 0xffffffff));
const avatarShapes = {
  orbit: true, clover: true, kite: true, hex: true, capsule: true, pebble: true,
  arch: true, petal: true, frame: true, wedge: true, ghost: true, cloud: true,
  octo: true, star: true, screen: true, pentagon: true, drop: true, triangle: true,
  soft: true, heart: true, talosCat: true, talosClassic: true, forestCourier: true, skyPilot: true,
  lightKeeper: true, potSprout: true, luckyCat: true, trailTanuki: true, lionDance: true, redPanda: true,
} satisfies Record<AppProtocol.AgentAvatarShape, true>;
const avatarColors = {
  ink: true, sand: true, orange: true, coral: true, red: true, pink: true,
  lilac: true, blue: true, cyan: true, mint: true, olive: true, slate: true,
} satisfies Record<AppProtocol.AgentAvatarColor, true>;
const avatarMaterials = {
  flat: true, plush: true, sticker: true, matrix: true, jelly: true,
} satisfies Record<AppProtocol.AgentAvatarMaterial, true>;
const agentAvatar = (value: unknown) => isRecord(value) && (
  (value.type === "preset" && onlyKeys(value, "type", "shape", "color", "material") &&
    typeof value.shape === "string" && Object.hasOwn(avatarShapes, value.shape) &&
    (value.material === undefined || (typeof value.material === "string" && Object.hasOwn(avatarMaterials, value.material))) &&
    typeof value.color === "string" &&
    Object.hasOwn(avatarColors, value.color)) ||
  (value.type === "image" && onlyKeys(value, "type", "fileId") && hasString(value, "fileId"))
);
const agentReadParams = (params: unknown) => isRecord(params) && agentRefParams(params.agentRef);
const agentDefinitionFields = (params: Record<string, unknown>) =>
  hasString(params, "name") && typeof params.enabled === "boolean" && hasString(params, "description") &&
  agentAvatar(params.avatar) && (params.modelSelection === null || isRecord(params.modelSelection));
const agentDefinitionParams = (params: unknown) => agentReadParams(params) && isRecord(params) && agentDefinitionFields(params);
const agentProviderKinds = {
  kernel: true, codex: true, antigravity: true, pi: true, claude: true,
} satisfies Record<AppProtocol.AgentProviderKind, true>;
const isAgentProviderKind = (kind: unknown) => typeof kind === "string" && Object.hasOwn(agentProviderKinds, kind);
const agentCreateParams = (params: unknown) => agentDefinitionParams(params) && isRecord(params) &&
  isAgentProviderKind(params.providerKind) && (params.teamId == null || nonBlank(params.teamId));
const existingSuccessor = (params: Record<string, unknown>) =>
  nonBlank(params.successorAgentId) && revision(params.expectedSuccessorRevision);
const transferParams = (params: Record<string, unknown>, ...keys: string[]) => {
  if (!agentReadParams(params) || !onlyKeys(params, "agentRef", "successorAgentId", "expectedSuccessorRevision", "newSuccessor", ...keys)) return false;
  const next = params.newSuccessor;
  if (next == null) return existingSuccessor(params);
  return params.successorAgentId == null && params.expectedSuccessorRevision == null &&
    isRecord(next) && onlyKeys(next, "agentId", "name", "enabled", "description", "providerKind", "avatar", "modelSelection") &&
    nonBlank(next.agentId) && agentDefinitionFields(next) && isAgentProviderKind(next.providerKind);
};
const agentUpdateParams = (params: unknown) => agentDefinitionParams(params) && isRecord(params) &&
  Number.isSafeInteger(params.expectedDefinitionRevision) && Number(params.expectedDefinitionRevision) >= 0 &&
  (params.expectedMetadataRevision === undefined || params.expectedMetadataRevision === null || (Number.isSafeInteger(params.expectedMetadataRevision) && Number(params.expectedMetadataRevision) >= 0));
const agentDeleteParams = (params: unknown) => agentReadParams(params) && isRecord(params) &&
  Number.isSafeInteger(params.expectedDefinitionRevision) && Number(params.expectedDefinitionRevision) >= 0;
const turnIdentity = (value: unknown) =>
  isRecord(value) && hasString(value, "sessionId") && hasString(value, "turnId");
const trajectoryParams = (params: unknown) => isRecord(params) && turnIdentity(params.identity);
const trajectoryPageParams = (params: unknown, limitKey: "limit" | "limitBytes") => {
  if (!isRecord(params) || !trajectoryParams(params)) return false;
  const limit = params[limitKey];
  return (params.cursor == null || (typeof params.cursor === "string" && params.cursor.length <= 2048)) &&
    // Match the wire u32 type; page-size clamping remains owned by the Service.
    (limit == null || (typeof limit === "number" && Number.isInteger(limit) && limit >= 0 && limit <= 0xffffffff));
};
const agentUserInput = (value: unknown) => isRecord(value) && Array.isArray(value.content);
const turnInput = (value: unknown) => {
  if (!isRecord(value)) {
    return false;
  }
  if (value.type === "message") {
    return agentUserInput(value.input);
  }
  if (value.type === "queuedMessage") {
    return typeof value.messageId === "string";
  }
  if (value.type !== "userActionResponse" || typeof value.actionId !== "string" || !isRecord(value.response)) {
    return false;
  }
  const { type, response } = value.response;
  if (type === "externalPermission") {
    return isRecord(response) && (response.type === "cancelled" ||
      (response.type === "selectedOption" && hasString(response, "optionId")));
  }
  if (type === "form") {
    return isRecord(response) && (response.type === "cancelled" ||
      (response.type === "submitted" && isRecord(response.values)));
  }
  return type === "question" || type === "sandboxApproval" || type === "dynamicToolResult";
};
const turnInputParams = (params: unknown) =>
  isRecord(params) && turnIdentity(params.identity) && turnInput(params.input);
const messageQueueSessionParams = (params: unknown) => hasString(params, "sessionId");
const messageQueueMessageParams = (params: unknown) =>
  messageQueueSessionParams(params) && hasString(params, "messageId");

const DESKTOP_RENDERER_METHOD_GUARDS = {
  "agentProvider/list": (params) => hasString(params, "nodeId"),
  "agentTeam/list": (params) => isRecord(params) && onlyKeys(params, "nodeId") && (params.nodeId == null || nonBlank(params.nodeId)),
  "agentTeam/create": (params) => isRecord(params) && onlyKeys(params, "nodeId", "teamId", "name") &&
    (params.nodeId == null || nonBlank(params.nodeId)) && (params.teamId == null || nonBlank(params.teamId)) && nonBlank(params.name),
  "agent/list": agentListParams,
  "agent/read": agentReadParams,
  "agent/create": agentCreateParams,
  "agent/update": agentUpdateParams,
  "agent/delete": agentDeleteParams,
  "agent/handoff": (params) => isRecord(params) && revision(params.expectedLeaderRevision) &&
    transferParams(params, "expectedLeaderRevision"),
  "agent/merge": (params) => isRecord(params) && revision(params.expectedMetadataRevision) &&
    typeof params.confirm === "boolean" && transferParams(params, "expectedMetadataRevision", "confirm"),
  "agent/moveTeam": (params) => isRecord(params) && agentReadParams(params) &&
    onlyKeys(params, "agentRef", "expectedMetadataRevision", "targetTeamId", "successorAgentId", "expectedSuccessorRevision") &&
    revision(params.expectedMetadataRevision) && nonBlank(params.targetTeamId) &&
    ((params.successorAgentId == null && params.expectedSuccessorRevision == null) || existingSuccessor(params)),
  "agent/send": (params) => isRecord(params) && agentReadParams(params) &&
    onlyKeys(params, "agentRef", "clientRequestId", "text") && nonBlank(params.clientRequestId) && nonBlank(params.text),
  "desktop/computerIdentity": (params) => params === null || params === undefined,
  "desktop/computerEnroll": (params) => isRecord(params) && (params.nodeId === undefined || params.nodeId === null || typeof params.nodeId === "string"),
  "computer/list": (params) => isRecord(params) &&
    [params.query, params.cursor].every((value) => value == null || typeof value === "string") &&
    (params.limit == null || (typeof params.limit === "number" && Number.isInteger(params.limit) && params.limit >= 0)),
  "computer/delete": (params) => hasString(params, "nodeId"),
  "computer/read": (params) => hasString(params, "nodeId"),
  "computer/rename": (params) => hasString(params, "nodeId") && hasString(params, "displayName"),
  "computer/setStatus": (params) => hasString(params, "nodeId") && isRecord(params) &&
    (params.status === "enabled" || params.status === "disabled"),
  "auth/login/cancel": authLoginSessionParams,
  "auth/login/start": authLoginStartParams,
  "auth/login/status": authLoginSessionParams,
  "auth/logout": emptyParams,
  "auth/session/clear": emptyParams,
  "auth/session/read": emptyParams,
  "config/get": configGetParams,
  "config/update": configWriteParams,
  "config/delete": (params) => hasString(params, "path"),
  "config/reload": emptyParams,
  "event/subscribe": sessionParams,
  "event/unsubscribe": (params) => hasString(params, "subscriptionId"),
  "artifact/publish": fileUploadParams,
  "artifact/list": artifactListParams,
  "file/upload": fileUploadParams,
  "file/list": fileListParams,
  "file/read": fileIdParams,
  "file/content": fileIdParams,
  "file/update": fileIdParams,
  "file/delete": fileIdParams,
  "fs/directory/create": fsDirectoryCreateParams,
  "fs/directory/read": fsDirectoryReadParams,
  "git/checkout/read": gitCheckoutParams,
  "git/worktree/manage": gitWorktreeManageParams,
  "git/worktree/inventory/list": emptyParams,
  "git/worktree/inventory/remove": gitWorktreeInventoryRemoveParams,
  "memory/entry/list": emptyParams,
  "memory/file/list": emptyParams,
  "memory/file/read": (params) => hasString(params, "date"),
  "memory/file/write": (params) => hasString(params, "date") && hasString(params, "content"),
  "memory/get": (params) => hasString(params, "memoryId"),
  "memory/search": (params) => hasString(params, "query"),
  "messageQueue/add": (params) =>
    messageQueueSessionParams(params) && isRecord(params) && agentUserInput(params.input),
  "messageQueue/list": messageQueueSessionParams,
  "automation/read": sessionParams,
  "automation/execute": (params) => sessionParams(params) && isRecord(params)
    && isRecord(params.action) && ["goal", "loop"].includes(String(params.action.target))
    && isRecord(params.action.action) && typeof params.action.action.type === "string",
  "automation/list": emptyParams,
  "automation/commandCatalog": emptyParams,
  "automation/resolveCommand": (params) => hasString(params, "text"),
  "builtinJob/list": (params) => hasString(params, "computerId"),
  "builtinJob/control": (params) => hasString(params, "computerId")
    && hasString(params, "executionInstanceId")
    && hasString(params, "jobId") && hasString(params, "action"),
  "messageQueue/update": (params) =>
    messageQueueMessageParams(params) && isRecord(params) && agentUserInput(params.input),
  "messageQueue/delete": messageQueueMessageParams,
  "messageQueue/reorder": (params) => messageQueueSessionParams(params) && hasArray(params, "messageIds"),
  "messageQueue/start": (params) =>
    messageQueueSessionParams(params) &&
    isRecord(params) &&
    (params.messageId === undefined || params.messageId === null || typeof params.messageId === "string"),
  "model/list": emptyParams,
  "project/create": (params) => hasString(params, "name") && hasString(params, "directory"),
  "project/delete": projectParams,
  "project/list": emptyParams,
  "project/patch": projectParams,
  "project/read": projectParams,
  "session/active_turn": sessionParams,
  "session/clear": sessionParams,
  "session/rebuildView": sessionParams,
  "session/close": sessionParams,
  "session/compact": sessionParams,
  "session/delete": sessionParams,
  "session/activity": (params) => {
    if (!isRecord(params) || !sessionParams(params) || !isRecord(params.action)) return false;
    const { type, kind, id } = params.action;
    if (type === "delegations" || type === "exchange" || type === "cancelDelegation") {
      if (!onlyKeys(params, "sessionId", "action") || !nonBlank(params.sessionId)) return false;
      if (type === "exchange") return onlyKeys(params.action, "type", "requestId") && nonBlank(params.action.requestId);
      if (type === "cancelDelegation") return onlyKeys(params.action, "type", "id") && nonBlank(id);
      return onlyKeys(params.action, "type");
    }
    return type === "accountStatus" || type === "nativeHistory" || type === "backgroundWork"
      || (type === "cancelWork" && (kind === "tool" || kind === "terminal" || kind === "subagent")
        && typeof id === "string" && id.trim().length > 0);
  },
  "session/history": sessionParams,
  "session/sideChat": value => {
    if (!isRecord(value) || !onlyKeys(value, "sessionId", "action") || !nonBlank(value.sessionId) || !isRecord(value.action)) return false;
    const action = value.action;
    if (action.type === "list") return onlyKeys(action, "type", "cursor") && (action.cursor === null || nonBlank(action.cursor));
    if (action.type === "stop") return onlyKeys(action, "type", "turn") && isRecord(action.turn)
      && onlyKeys(action.turn, "sessionId", "turnId") && nonBlank(action.turn.sessionId) && nonBlank(action.turn.turnId);
    if (!nonBlank(action.clientRequestId)) return false;
    if (!(action.type === "ask" && action.sideId === null) && !nonBlank(action.sideId)) return false;
    if (action.type === "ask") return onlyKeys(action, "type", "sideId", "clientRequestId", "input", "modelSelection", "userPermissionMode")
      && agentUserInput(action.input)
      && (action.userPermissionMode === undefined || (typeof action.userPermissionMode === "string" && ["askForApproval", "approveForMe", "fullAccess"].includes(action.userPermissionMode)))
      && (action.modelSelection === undefined || isRecord(action.modelSelection));
    return action.type === "startMain" && nonBlank(action.text) && onlyKeys(action, "type", "sideId", "clientRequestId", "text");
  },
  "session/subagents": sessionParams,
  "swarm/list": sessionParams,
  "swarm/get": (value) => sessionParams(value) && hasString(value, "taskId"),
  "swarm/start": (value) => sessionParams(value) && hasString(value, "objective") && hasString(value, "clientRequestId"),
  "swarm/board/list": (value) => isRecord(value) && sessionParams(value) && hasString(value, "taskId") && isRecord(value.page),
  "swarm/decide": (value) => {
    if (!isRecord(value) || !sessionParams(value) || !isRecord(value.decision)) return false;
    const { action, expectedRevision } = value.decision;
    return hasString(value.decision, "taskId") && hasString(value.decision, "clientRequestId")
      && isRecord(expectedRevision) && Number.isSafeInteger(expectedRevision.objectiveRevision)
      && Number.isSafeInteger(expectedRevision.planRevision)
      && (action === "confirm" || action === "reject" || action === "cancel" || (isRecord(action) && isRecord(action.edit)));
  },
  "session/list": emptyParams,
  "session/count": (params) => isRecord(params) && Object.keys(params).length === 0,
  "session/patch": sessionParams,
  "session/get": sessionParams,
  "session/fork": (params) => sessionParams(params) && hasString(params, "atTurnId") && hasString(params, "requestId"),
  "session/send": (params) => {
    if (!isRecord(params) || !sessionParams(params) || !hasString(params, "clientRequestId")) return false;
    if (Object.keys(params).some((key) => !["sessionId", "clientRequestId", "input"].includes(key))) return false;
    const { input } = params;
    if (!isRecord(input)) return false;
    if (input.type === "text") return hasString(input, "text") && Object.keys(input).every((key) => key === "type" || key === "text");
    return input.type === "forward" && turnIdentity(input.turn) && hasString(input, "messageId")
      && Object.keys(input).every((key) => ["type", "turn", "messageId"].includes(key));
  },
  "timeline/recover": sessionParams,
  "plugin/source/list": emptyParams,
  "plugin/source/add": pluginSourceAddParams,
  "plugin/source/refresh": pluginSourceIdParams,
  "plugin/source/remove": pluginSourceIdParams,
  "plugin/search": pluginSearchParams,
  "mcp/server/import": (params) => isRecord(params) && typeof params.json === "string" && params.json.length <= 256 * 1024 && (params.conflictPolicy === "reject" || params.conflictPolicy === "replace"),
  "mcp/server/auth/start": (params) => isRecord(params) && mcpDefinitionRef(params.server) && isRecord(params.config) && (params.clientSecret === undefined || typeof params.clientSecret === "string"),
  "mcp/server/auth/read": (params) => isRecord(params) && mcpDefinitionRef(params.server),
  "mcp/server/credentials/update": (params) => isRecord(params) && mcpDefinitionRef(params.server) && isRecord(params.change) && (params.change.type === "clear" || (params.change.type === "replace" && mcpCredentials(params.change.credentials))),
  "mcp/server/list": (params) => isRecord(params) &&
    (params.cursor === undefined || params.cursor === null || (typeof params.cursor === "string" && params.cursor.length <= 256)) &&
    (params.limit === undefined || params.limit === null || (typeof params.limit === "number" && Number.isInteger(params.limit) && params.limit >= 1 && params.limit <= 200)),
  "plugin/list": pluginListParams,
  "plugin/read": pluginReadParams,
  "plugin/install": pluginInstallParams,
  "plugin/update": pluginUpdateParams,
  "plugin/uninstall": pluginInstallIdParams,
  "plugin/enable": pluginInstallIdParams,
  "plugin/disable": pluginInstallIdParams,
  "profile/read": emptyParams,
  "trajectory/capabilities": (params) => params == null,
  "trajectory/readTurn": (params) => trajectoryPageParams(params, "limit"),
  "trajectory/readRequest": (params) => trajectoryParams(params) && hasString(params, "modelRequestId"),
  "trajectory/readTool": (params) => trajectoryParams(params) && hasString(params, "callId"),
  "trajectory/readPayload": (params) => trajectoryPageParams(params, "limitBytes") && hasString(params, "payloadId"),
  "skills/list": emptyParams,
  "skills/refresh": emptyParams,
  "skills/suggest": (params) =>
    isRecord(params) &&
    typeof params.query === "string" &&
    (params.limit === undefined || typeof params.limit === "number"),
  "skills/read": skillSelectorParams,
  "skills/resolve": (params) =>
    isRecord(params) &&
    typeof params.text === "string" &&
    Array.isArray(params.selected) &&
    params.selected.every(skillSelector),
  "turn/input": turnInputParams,
  "turn/withdrawInput": (params) => isRecord(params) && turnIdentity(params.identity) &&
    nonBlank(params.messageId) && nonBlank(params.clientRequestId),
  "turn/interrupt": (params) => isRecord(params) && turnIdentity(params.identity),
  "turn/retry": (params) =>
    hasString(params, "sessionId") &&
    isRecord(params) &&
    agentUserInput(params.input) &&
    hasString(params, "clientMessageId") &&
    hasString(params, "retryOfMessageId"),
  "turn/start": (params) =>
    isRecord(params) &&
    hasString(params, "sessionId") &&
    agentUserInput(params.input) &&
    (params.clientRequestId === null || hasString(params, "clientRequestId")),
  "user/current": emptyParams,
  "file/preview/prepare": params => isRecord(params) && isRecord(params.source)
    && (params.source.kind === "file" ? hasString(params.source, "fileId")
      : params.source.kind === "sessionPath" && hasString(params.source, "sessionId") && hasString(params.source, "path")),
  "file/preview/read": params => hasString(params, "previewId") && hasString(params, "resourcePath"),
  "file/preview/close": params => hasString(params, "previewId"),
  "workspace/info": emptyParams,
  "workspace/doc/list": emptyParams,
  "workspace/doc/read": (params) => hasString(params, "kind"),
  "workspace/doc/write": (params) => hasString(params, "kind") && hasString(params, "content"),
  "desktop/streamOpen":(params)=>hasString(params,"streamId")&&hasString(params,"ticket"),
  "desktop/streamSend":(params)=>hasString(params,"streamId")&&hasString(params,"dataBase64"),
  "desktop/streamClose":(params)=>hasString(params,"streamId"),
  "browser/operate": browserParams,
  "desktop/open": desktopOpenParams,
} satisfies Record<DesktopRendererMethod, ParamGuard>;

export function assertDesktopRendererInvoke(
  method: unknown,
  params: unknown,
  options?: unknown,
): {
  method: DesktopRendererMethod;
  actorCredentials?: AppProtocol.ActorCredentials | null;
} {
  if (typeof method !== "string" || !isDesktopRendererMethod(method)) {
    throw new Error(`Desktop renderer method is not allowed: ${String(method)}`);
  }

  const guard = DESKTOP_RENDERER_METHOD_GUARDS[method];
  if (!guard(params)) {
    throw new Error(`Invalid desktop renderer params for method: ${method}`);
  }
  return {
    method,
    actorCredentials: parseActorCredentials(options),
  };
}

export function isDesktopRendererMethod(method: string): method is DesktopRendererMethod {
  return method in DESKTOP_RENDERER_METHOD_GUARDS;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function hasString(params: unknown, key: string): boolean {
  return isRecord(params) && typeof params[key] === "string";
}

function hasArray(params: unknown, key: string): boolean {
  return isRecord(params) && Array.isArray(params[key]);
}

function parseActorCredentials(options: unknown): AppProtocol.ActorCredentials | null {
  if (options === undefined || options === null) {
    return null;
  }
  if (!isRecord(options)) {
    throw new Error("Invalid desktop renderer invoke options.");
  }
  const credentials = options.actorCredentials;
  if (credentials === undefined || credentials === null) {
    return null;
  }
  if (!isRecord(credentials) || !isRecord(credentials.credential)) {
    throw new Error("Invalid desktop renderer actor credentials.");
  }
  const credential = credentials.credential;
  if (credential.type !== "existing_session_token" || typeof credential.token !== "string") {
    throw new Error("Invalid desktop renderer actor credentials.");
  }
  return {
    credential: {
      type: "existing_session_token",
      token: credential.token,
    },
  };
}

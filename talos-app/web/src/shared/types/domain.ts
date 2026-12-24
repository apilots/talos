import { i18n } from "@/shared/i18n/setup";
import { jsonContentValue } from "@talos/sdk-browser";
import type { TalosContentItem } from "./protocol";
import type {
  ProjectView,
  SessionUiStatus,
  StreamSessionState,
} from "./ui";

export const UNBOUND_PROJECT_ID = "__unbound_project__";
const DEFAULT_SESSION_TITLE = "Untitled Session";

export function getEffectiveSessionStatus(
  transientStatus?: SessionUiStatus,
  streamState?: StreamSessionState,
): SessionUiStatus {
  if (streamState?.pendingUserAction) {
    return "running";
  }

  if (streamState?.error || transientStatus === "error") {
    return "error";
  }

  if (
    streamState?.isStreaming ||
    streamState?.connectionState === "awaiting" ||
    streamState?.connectionState === "detached" ||
    streamState?.connectionState === "reconnecting" ||
    streamState?.connectionState === "cancelling"
  ) {
    return "running";
  }

  return "done";
}

export function deriveProjectName(directory: string) {
  const normalized = directory.trim().replace(/\/+$/, "");
  return normalized.split("/").filter(Boolean).at(-1) || "project";
}

function normalizeProjectDirectory(directory?: string | null) {
  return directory?.trim() || null;
}

export function createDefaultProjects(): ProjectView[] {
  const now = Date.now();
  return [
    {
      id: UNBOUND_PROJECT_ID,
      name: i18n.t("common:noProject"),
      directory: null,
      createdAt: now,
      updatedAt: now,
      origin: "default",
      sessionCount: 0,
    },
  ];
}

export function describeProjectDirectory(directory?: string | null) {
  return normalizeProjectDirectory(directory) ?? i18n.t("common:noProject");
}

// Pending removals have no filesystem failure reason, even when directory details remain.
export function isProjectRemovalPending(project: ProjectView) {
  return project.status?.state === "missing" && project.status.reason === null;
}

export function getProjectViewKey(project: ProjectView) {
  return project.id;
}

export function hasRealSessionTitle(title?: string | null) {
  const normalized = title?.trim() ?? "";
  return normalized.length > 0 && normalized !== DEFAULT_SESSION_TITLE;
}

export function resolveProjectView(projects: ProjectView[], projectId?: string | null) {
  return projects.find((project) => project.id === projectId) ?? projects[0];
}

export function isUnboundProject(projectId?: string | null) {
  return !projectId || projectId === UNBOUND_PROJECT_ID;
}

export function outputContentToText(content: TalosContentItem[]) {
  return content
    .map((item) => {
      switch (item.type) {
        case "text":
          return item.text;
        case "json":
          return JSON.stringify(jsonContentValue(item.value), null, 2);
        case "subagent_result":
          return `subagent:${item.result.operation}`;
        case "file_read":
          return item.content;
        case "diff":
          return `diff: ${item.files.length} file(s)`;
        case "search_results":
          return item.matches
            .map((match) => `${match.path}:${match.line}: ${match.text}`)
            .join("\n");
        case "bash_output":
          return [item.stdout, item.stderr].filter(Boolean).join("\n") || `${item.status}`;
        case "web_reference":
          return [item.title ?? item.url, item.title ? item.url : "", item.snippet ?? ""]
            .filter(Boolean)
            .join("\n");
        case "image":
          return `${item.label} (file ${item.fileId})`;
        case "artifact_ref":
          return item.label ?? item.artifact_id;
        case "mcp_resource_ref":
          return `${item.server}:${item.uri}`;
        case "progress":
          return item.message;
        default:
          return assertNeverToolContentItem(item);
      }
    })
    .join("\n");
}

function assertNeverToolContentItem(item: never): string {
  return JSON.stringify(item);
}

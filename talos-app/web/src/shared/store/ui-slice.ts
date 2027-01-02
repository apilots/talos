import { createDefaultProjects, getProjectViewKey } from "@/shared/types/domain";
import type { ProjectView } from "@/shared/types/ui";
import { normalizeWorkspaceWebpageUrl, workspaceWindowKey, type FilePreviewPosition, type WorkspaceWindow } from "./workspace-window";
import { emptyWorkspace, snapshotWorkspace, workspaceBelongsToScope, workspaceOwnerKey, type WorkspaceOwner, type WorkspaceSnapshot } from "./workspace-state";
import { createUuid } from "@/shared/lib/uuid";
import type { DesktopBrowserState } from "@talos/sdk-app-server/desktop";
import { DEFAULT_APP_ICON_ID, type AppIconId } from "@/shared/app-icons/catalog";

type UiTheme = "dark" | "light";
type Locale = "en" | "zh-CN";
export const SIDEBAR_WIDTH = { initial: 296, min: 224, max: 480 } as const;
export const WORKSPACE_WIDTH = { initial: 480, min: 360, max: 1040 } as const;
type ResizingPane = "sidebar" | "workspace" | null;

export interface UiSlice {
  desktopBrowser: DesktopBrowserState | null;
  syncDesktopBrowser: (state: DesktopBrowserState | null, presentation?: "split" | "hint") => void;
  workspaceAgentTabId: string | null;
  workspaceFocusRevision: number;
  mainConversationRequest: { sessionId: string } | null;
  requestMainConversation: (sessionId: string | null) => void;
  sidebarWidth: number;
  workspaceWidth: number | null;
  resizingPane: ResizingPane;
  setSidebarWidth: (width: number) => void;
  setWorkspaceWidth: (width: number | null) => void;
  setResizingPane: (pane: ResizingPane) => void;
  workspaceWindows: WorkspaceWindow[];
  workspaceActiveKey: string | null;
  workspaceOpen: boolean;
  workspaceExpanded: boolean;
  workspaceOwner: WorkspaceOwner | null;
  workspaceSnapshots: Record<string, WorkspaceSnapshot>;
  setWorkspaceContext: (owner: WorkspaceOwner, restoreOpen: boolean) => void;
  openWorkspaceWindow: (window: Exclude<WorkspaceWindow, { kind: "webpage" | "browser" }>) => void;
  bindSideChat: (ownerKey: string, draftId: string, sessionId: string, title: string) => void;
  createWorkspaceWebpage: () => void;
  openWorkspaceWebpage: (url: string) => void;
  selectWorkspaceWindow: (key: string) => void;
  closeWorkspaceWindow: (key: string) => void;
  closeWorkspaceFileWindows: (fileId: string, nodeId?: string) => void;
  closeSideChats: (ownerKey: string, nodeId?: string) => void;
  navigateWorkspaceWebpage: (ownerKey: string, key: string, url: string, title?: string) => void;
  setWorkspacePreviewPosition: (ownerKey: string, key: string, position: FilePreviewPosition | undefined) => void;
  setWorkspaceOpen: (open: boolean) => void;
  setWorkspaceExpanded: (expanded: boolean) => void;
  uiTheme: UiTheme;
  appIconId: AppIconId;
  appIconDesktopFailed: boolean;
  locale: Locale;
  sidebarOpen: boolean;
  activeProjectId: string;
  setUiTheme: (theme: UiTheme) => void;
  setAppIconId: (id: AppIconId) => void;
  setLocale: (locale: Locale) => void;
  setSidebarOpen: (open: boolean) => void;
  setActiveProjectId: (projectId: string) => void;
}

export type UiSliceSetter = (updater: (state: UiSlice) => Partial<UiSlice>) => void;

const defaultProjects = createDefaultProjects();

export function normalizeProjects(projects?: ProjectView[]) {
  const normalized = new Map<string, ProjectView>();

  for (const project of defaultProjects) {
    normalized.set(getProjectViewKey(project), project);
  }

  for (const project of projects ?? []) {
    const key = getProjectViewKey(project);
    const current = normalized.get(key);
    if (!current) {
      normalized.set(key, project);
      continue;
    }

    normalized.set(key, {
      ...current,
      ...project,
      name: project.name || current.name,
      origin: current.origin === "default" ? current.origin : (project.origin ?? current.origin),
      sessionCount: project.sessionCount ?? current.sessionCount,
      updatedAt: Math.max(project.updatedAt, current.updatedAt),
    });
  }

  return [...normalized.values()].sort((left, right) => {
    if (left.origin === "default") {
      return -1;
    }
    if (right.origin === "default") {
      return 1;
    }
    return right.updatedAt - left.updatedAt;
  });
}

export function createUiSlice(set: UiSliceSetter): UiSlice {
  const updateWorkspace: UiSliceSetter = updater => set(state => {
    const next = updater(state);
    if (next.workspaceOpen !== undefined) next.workspaceAgentTabId = null;
    return { ...next, ...(state.workspaceOwner ? { workspaceSnapshots: {
      ...state.workspaceSnapshots, [workspaceOwnerKey(state.workspaceOwner)]: snapshotWorkspace({ ...state, ...next }),
    } } : {}) };
  });
  const removeWindows = (matches: (window: WorkspaceWindow) => boolean, ownerKey?: string) => set(state => {
    const reconcile = (snapshot: WorkspaceSnapshot): WorkspaceSnapshot => {
      const index = snapshot.workspaceWindows.findIndex(matches);
      if (index < 0) return snapshot;
      const windows = snapshot.workspaceWindows.filter((window) => !matches(window));
      const activeStillExists = snapshot.workspaceActiveKey
        ? windows.some((window) => workspaceWindowKey(window) === snapshot.workspaceActiveKey)
        : false;
      const neighbor = windows[Math.min(index, windows.length - 1)];
      return {
        workspaceWindows: windows,
        workspaceActiveKey: activeStillExists
          ? snapshot.workspaceActiveKey
          : neighbor ? workspaceWindowKey(neighbor) : null,
        workspaceOpen: windows.length > 0 && snapshot.workspaceOpen,
      };
    };
    const current = !ownerKey || (state.workspaceOwner && workspaceOwnerKey(state.workspaceOwner) === ownerKey)
      ? reconcile(snapshotWorkspace(state)) : snapshotWorkspace(state);
    const snapshots = Object.fromEntries(
      Object.entries(state.workspaceSnapshots).map(([key, snapshot]) => [key, !ownerKey || key === ownerKey ? reconcile(snapshot) : snapshot]),
    );
    if (state.workspaceOwner) {
      snapshots[workspaceOwnerKey(state.workspaceOwner)] = current;
    }
    const currentChanged = current.workspaceWindows.length !== state.workspaceWindows.length;
    return {
      ...(currentChanged ? {
        ...current,
        workspaceExpanded: current.workspaceWindows.length > 0 && state.workspaceExpanded,
        workspaceFocusRevision: state.workspaceFocusRevision + 1,
      } : {}),
      workspaceSnapshots: snapshots,
    };
  });
  const updateOwnedWindows = (ownerKey: string, update: (windows: WorkspaceWindow[]) => WorkspaceWindow[]) => set(state => {
    const current = !!state.workspaceOwner && workspaceOwnerKey(state.workspaceOwner) === ownerKey;
    const snapshot = current ? snapshotWorkspace(state) : state.workspaceSnapshots[ownerKey];
    if (!snapshot) return {};
    const selected = snapshot.workspaceWindows.findIndex(entry => workspaceWindowKey(entry) === snapshot.workspaceActiveKey);
    const workspaceWindows = update(snapshot.workspaceWindows);
    const workspaceActiveKey = workspaceWindows[selected] ? workspaceWindowKey(workspaceWindows[selected]) : snapshot.workspaceActiveKey;
    const next = { ...snapshot, workspaceWindows, workspaceActiveKey };
    return { ...(current ? { workspaceWindows, workspaceActiveKey } : {}), workspaceSnapshots: { ...state.workspaceSnapshots, [ownerKey]: next } };
  });
  return {
    workspaceFocusRevision: 0,
    desktopBrowser: null,
    workspaceAgentTabId: null,
    syncDesktopBrowser: (browser, presentation) => set(state => {
      const previous = state.desktopBrowser;
      if (browser && previous?.sessionId === browser.sessionId && browser.revision <= previous.revision) return {};
      const byId = new Map(browser?.tabs.map(tab => [tab.id, { ...tab, kind: "browser" as const }]) ?? []);
      const known = new Set(previous?.tabs.map(tab => tab.id));
      const context = state.workspaceOwner?.context;
      const start = browser?.agentStart;
      const agentTab = presentation && !state.workspaceOpen && start && context?.kind === "session" && context.sessionId === start.sessionId
        ? byId.get(start.tabId) : undefined;
      const reconcile = (snapshot: WorkspaceSnapshot, current: boolean): WorkspaceSnapshot => {
        const windows: WorkspaceWindow[] = snapshot.workspaceWindows.flatMap((window): WorkspaceWindow[] => {
          if (window.kind !== "browser") return [window];
          const tab = byId.get(window.id); return tab ? [tab] : [];
        });
        if (current) windows.push(...[...byId.values()].filter(tab => (!known.has(tab.id) || tab === agentTab) && !windows.some(window => window.kind === "browser" && window.id === tab.id)));
        const reveal = current && browser?.revealTabId ? windows.find(window => window.kind === "browser" && window.id === browser.revealTabId) : undefined;
        const selected = windows.find(window => workspaceWindowKey(window) === snapshot.workspaceActiveKey);
        const neighbor = windows[Math.max(0, Math.min(snapshot.workspaceWindows.findIndex(window => workspaceWindowKey(window) === snapshot.workspaceActiveKey), windows.length - 1))];
        const preview = current ? agentTab : undefined;
        const active = reveal ?? preview ?? selected ?? neighbor;
        return { workspaceWindows: windows, workspaceActiveKey: active ? workspaceWindowKey(active) : null,
          workspaceOpen: windows.length > 0 && (Boolean(reveal) || snapshot.workspaceOpen || (Boolean(preview) && presentation === "split")) };
      };
      const next = reconcile(snapshotWorkspace(state), true);
      const reveal = next.workspaceActiveKey !== state.workspaceActiveKey && browser?.revealTabId && next.workspaceWindows.some(window => window.kind === "browser" && window.id === browser.revealTabId);
      const snapshots = Object.fromEntries(Object.entries(state.workspaceSnapshots).map(([key, snapshot]) => [key,
        state.workspaceOwner && workspaceBelongsToScope(key, state.workspaceOwner.scope) ? reconcile(snapshot, false) : snapshot]));
      if (state.workspaceOwner) snapshots[workspaceOwnerKey(state.workspaceOwner)] = next;
      // Loading and title updates can arrive before React commits the initial presentation.
      const retained = state.workspaceAgentTabId && byId.has(state.workspaceAgentTabId) ? state.workspaceAgentTabId : null;
      return { ...next, workspaceSnapshots: snapshots, desktopBrowser: browser,
        workspaceAgentTabId: browser?.revealTabId ? null : agentTab?.id ?? retained,
        workspaceFocusRevision: state.workspaceFocusRevision + (reveal ? 1 : 0), workspaceExpanded: next.workspaceWindows.length > 0 && state.workspaceExpanded };
    }),
    mainConversationRequest: null,
    requestMainConversation: sessionId => sessionId
      ? updateWorkspace(() => ({ mainConversationRequest: { sessionId }, workspaceOpen: false, workspaceExpanded: false }))
      : set(() => ({ mainConversationRequest: null })),
    sidebarWidth: SIDEBAR_WIDTH.initial,
    workspaceWidth: null,
    resizingPane: null,
    setSidebarWidth: width => set(() => ({ sidebarWidth: Math.round(Math.min(SIDEBAR_WIDTH.max, Math.max(SIDEBAR_WIDTH.min, width))) })),
    setWorkspaceWidth: width => set(() => ({ workspaceWidth: width === null ? null : Math.round(Math.min(WORKSPACE_WIDTH.max, Math.max(WORKSPACE_WIDTH.min, width))) })),
    setResizingPane: resizingPane => set(() => ({ resizingPane })),
    workspaceWindows: [],
    workspaceActiveKey: null,
    workspaceOpen: false,
    workspaceExpanded: false,
    workspaceOwner: null,
    workspaceSnapshots: {},
    setWorkspaceContext: (owner, restoreOpen) => set(state => {
      const key = workspaceOwnerKey(owner);
      if (state.workspaceOwner && workspaceOwnerKey(state.workspaceOwner) === key) return {};
      const snapshot = state.workspaceSnapshots[key] ?? emptyWorkspace;
      return { ...snapshot, workspaceOwner: owner, workspaceOpen: restoreOpen && snapshot.workspaceOpen, workspaceExpanded: false, workspaceAgentTabId: null };
    }),
    openWorkspaceWindow: (window) => updateWorkspace((state) => {
      if ((window.kind === "sideChat" || window.kind === "subagents" || window.kind === "swarm" || window.kind === "artifacts") && (state.workspaceOwner?.context.kind !== "session" || state.workspaceOwner.context.sessionId !== window.sessionId)) return {};
      const key = workspaceWindowKey(window);
      const existing = state.workspaceWindows.some(entry => workspaceWindowKey(entry) === key);
      const windows = existing ? state.workspaceWindows.map(entry => {
        if (workspaceWindowKey(entry) !== key) return entry;
        if (window.kind === "artifacts") return window.nodeId ? window : entry;
        if (window.kind === "subagents") return { ...window, listRevision: state.workspaceFocusRevision + 1 };
        if (window.kind === "swarm") return window.create || window.swarmId ? window : entry;
        return "position" in window && window.position ? { ...entry, position: window.position } : entry;
      }) : [...state.workspaceWindows, window];
      return {
        workspaceWindows: windows,
        workspaceActiveKey: key,
        workspaceOpen: true,
        workspaceFocusRevision: state.workspaceFocusRevision + 1,
      };
    }),
    bindSideChat: (ownerKey, draftId, sessionId, title) => updateOwnedWindows(ownerKey, windows =>
      windows.map(entry => entry.kind === "sideChat" && entry.draft && entry.id === draftId
        ? { ...entry, draft: false, id: sessionId, title } : entry)),
    createWorkspaceWebpage: () => updateWorkspace((state) => {
      const window: WorkspaceWindow = { kind: "webpage", id: createUuid(), url: "" };
      return { workspaceWindows: [...state.workspaceWindows, window], workspaceActiveKey: workspaceWindowKey(window), workspaceOpen: true, workspaceFocusRevision: state.workspaceFocusRevision + 1 };
    }),
    openWorkspaceWebpage: url => updateWorkspace(state => {
      const address = normalizeWorkspaceWebpageUrl(url);
      if (!address) throw new Error("Enter an HTTP or HTTPS address without credentials.");
      const existing = state.workspaceWindows.find(window => window.kind === "webpage" && window.url === address);
      const window: WorkspaceWindow = existing ?? { kind: "webpage", id: createUuid(), url: address };
      return { workspaceWindows: existing ? state.workspaceWindows : [...state.workspaceWindows, window], workspaceActiveKey: workspaceWindowKey(window), workspaceOpen: true, workspaceFocusRevision: state.workspaceFocusRevision + 1 };
    }),
    selectWorkspaceWindow: (key) => updateWorkspace((state) => state.workspaceWindows.some(window => workspaceWindowKey(window) === key)
      ? { workspaceActiveKey: key, workspaceOpen: true, workspaceFocusRevision: state.workspaceFocusRevision + 1 } : {}),
    closeWorkspaceWindow: (key) => updateWorkspace((state) => {
      const index = state.workspaceWindows.findIndex(window => workspaceWindowKey(window) === key);
      if (index < 0) return {};
      const windows = state.workspaceWindows.filter(window => workspaceWindowKey(window) !== key);
      const next = windows[Math.min(index, windows.length - 1)];
      return {
        workspaceWindows: windows,
        workspaceActiveKey: state.workspaceActiveKey === key ? next ? workspaceWindowKey(next) : null : state.workspaceActiveKey,
        workspaceOpen: windows.length > 0 && state.workspaceOpen,
        workspaceExpanded: windows.length > 0 && state.workspaceExpanded,
        workspaceFocusRevision: state.workspaceFocusRevision + 1,
      };
    }),
    closeWorkspaceFileWindows: (fileId, nodeId) => removeWindows(window =>
      (window.kind === "file" || window.kind === "fileDetails") && window.fileId === fileId
      && (nodeId === undefined || window.nodeId === undefined || window.nodeId === nodeId)),
    closeSideChats: (ownerKey, nodeId) => removeWindows(window =>
      window.kind === "sideChat" && (!nodeId || window.nodeId === nodeId), ownerKey),
    setWorkspacePreviewPosition: (ownerKey, key, position) => updateOwnedWindows(ownerKey, windows => windows.map(window => workspaceWindowKey(window) === key && (window.kind === "file" || window.kind === "sessionFile") ? { ...window, position } : window)),
    navigateWorkspaceWebpage: (ownerKey, key, url, title) => {
      const address = normalizeWorkspaceWebpageUrl(url);
      if (!address) throw new Error("Enter an HTTP or HTTPS address without credentials.");
      updateOwnedWindows(ownerKey, windows => windows.map(window => window.kind === "webpage" && workspaceWindowKey(window) === key ? { ...window, url: address, title } : window));
    },
    setWorkspaceOpen: (open) => updateWorkspace((state) => ({
      workspaceOpen: open && state.workspaceWindows.length > 0,
      ...(!open ? { workspaceExpanded: false } : {}),
    })),
    setWorkspaceExpanded: (expanded) => set((state) => ({ workspaceExpanded: expanded && state.workspaceOpen })),
    uiTheme: "light",
    appIconId: DEFAULT_APP_ICON_ID,
    appIconDesktopFailed: false,
    locale: "en",
    sidebarOpen: true,
    activeProjectId: defaultProjects[0].id,
    setUiTheme: (uiTheme) => set(() => ({ uiTheme })),
    setAppIconId: (appIconId) => set(() => ({ appIconId, appIconDesktopFailed: false })),
    setLocale: (locale) => set(() => ({ locale })),
    setSidebarOpen: (sidebarOpen) => set(() => ({ sidebarOpen })),
    setActiveProjectId: (activeProjectId) => set(() => ({ activeProjectId })),
  };
}

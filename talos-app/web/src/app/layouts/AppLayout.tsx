import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import { ComputerRail, useComputers, useSelectedComputerId, useProductScope } from "@/features/computers";
import { SwarmProvider } from "@/features/swarm";
import { SidebarContainer, useSessionQuery } from "@/features/chat";
import { sessionPath } from "@/shared/api/session-route";
import { useAppStore } from "@/shared/store/app-store";
import { AppNavigation, AppSessionContext, AppTopBar, WorkspaceControls } from "./AppTopBar";
import { ComputerHomePage } from "@/pages/home/ComputerHomePage";
import { RightWorkspace } from "./RightWorkspace";
import { AppSidebar } from "./AppSidebar";
import { AppMainContent } from "./AppMainContent";
import { AppBusinessRegion } from "./AppBusinessRegion";
import { layoutWidths } from "./layout-sizing";
import { workspaceBelongsToScope, workspaceContextForPath } from "@/shared/store/workspace-state";
import { useDesktopBrowserWorkspace } from "@/features/web-preview";

/** Five areas: app navigation, rail, project/sidebar, route content, workspace. */
export function AppLayout() {
  const location = useLocation();
  const sessionId = location.pathname.startsWith("/sessions/") ? location.pathname.slice("/sessions/".length) : "";
  // The Session page owns loading and admission. Navigation observes its cache.
  const { data, error } = useSessionQuery(sessionId, false);
  const session = !error && data?.id === sessionId ? data : undefined;
  const swarmNode = session?.sessionKind === "standard" ? session.nodeId : undefined;
  const { selected: computer } = useComputers();
  const computerId = useSelectedComputerId();
  const scope = useProductScope();
  const navigate = useNavigate();
  const request = useAppStore(state => state.mainConversationRequest);
  useEffect(() => {
    // Settings retains the workspace but unmounts the conversation panel.
    if (!request || !location.pathname.startsWith("/settings")) return;
    useAppStore.getState().requestMainConversation(null);
    void navigate(sessionPath(request.sessionId, computerId));
  }, [request, location.pathname, computerId, navigate]);
  const sidebarOpen = useAppStore(state => state.sidebarOpen);
  const setSidebarOpen = useAppStore(state => state.setSidebarOpen);
  const workspaceOpen = useAppStore(state => state.workspaceOpen);
  const workspaceExpanded = useAppStore(state => state.workspaceExpanded);
  const windows = useAppStore(state => state.workspaceWindows);
  const hasWorkspace = useAppStore(state => state.workspaceWindows.length > 0 || Object.entries(state.workspaceSnapshots).some(([key, snapshot]) => workspaceBelongsToScope(key, scope) && snapshot.workspaceWindows.length > 0));
  const sidebarWidth = useAppStore(state => state.sidebarWidth);
  const workspaceWidth = useAppStore(state => state.workspaceWidth);
  const setWorkspaceWidth = useAppStore(state => state.setWorkspaceWidth);
  const resizing = useAppStore(state => state.resizingPane !== null);
  const [viewport, setViewport] = useState(() => ({ wide: window.matchMedia("(min-width: 1024px)").matches, width: window.innerWidth }));
  const [sidebarDrawerOpen, setSidebarDrawerOpen] = useState(false);
  const { wide } = viewport;
  const agentsPage = location.pathname === "/agents" || location.pathname.startsWith("/agents/");
  const standalonePage = agentsPage || location.pathname === "/computers" || location.pathname.startsWith("/settings");
  useDesktopBrowserWorkspace(standalonePage ? undefined : wide ? "split" : "hint");
  const setWorkspaceContext = useAppStore(state => state.setWorkspaceContext);
  useLayoutEffect(() => {
    if (location.pathname.startsWith("/settings") && useAppStore.getState().workspaceOwner?.scope === scope) return;
    setWorkspaceContext({ scope, context: workspaceContextForPath(location.pathname) }, window.matchMedia("(min-width: 1024px)").matches);
  }, [scope, location.pathname, setWorkspaceContext]);
  const params = new URLSearchParams(location.search);
  const scopedLibrary = location.pathname === "/files" && (params.get("computerId")?.trim() || params.get("sessionId")?.trim());
  const choosingComputer = !computerId && !scopedLibrary && !standalonePage && !location.pathname.startsWith("/sessions/");
  const contentKey = choosingComputer ? "chooser"
    : location.pathname.startsWith("/sessions/") ? "session"
    : computerId ?? "pending";
  const sidebarAvailable = !choosingComputer && !standalonePage;
  const showSidebar = sidebarAvailable && (wide ? sidebarOpen : sidebarDrawerOpen);
  const workspaceVisible = workspaceOpen && windows.length > 0;
  const workspaceModal = workspaceVisible && (workspaceExpanded || !wide);
  const sidebarVisible = showSidebar && !workspaceModal;
  const sidebarModal = sidebarVisible && !wide;
  useEffect(() => {
    // A narrow modal is a transient user action, not the persisted wide layout.
    if (wide || workspaceModal || !sidebarAvailable) setSidebarDrawerOpen(false);
  }, [wide, workspaceModal, sidebarAvailable]);
  const sidebarToggle = useRef<HTMLButtonElement>(null);
  const workspaceToggle = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const viewport = window.matchMedia("(min-width: 1024px)");
    const update = () => setViewport({ wide: viewport.matches, width: window.innerWidth });
    update(); viewport.addEventListener("change", update);window.addEventListener("resize", update);
    return () => { viewport.removeEventListener("change", update);window.removeEventListener("resize", update); };
  }, []);
  const browsingFiles = windows.some(tab => tab.kind === "artifacts" || tab.kind === "fileDetails" || tab.kind === "file");
  const initialWidth = browsingFiles ? Math.min(820, Math.round(viewport.width * 0.46)) : null;
  const sizes = layoutWidths(viewport.width - 56, wide && sidebarVisible, workspaceVisible && !workspaceModal, sidebarWidth, workspaceWidth ?? initialWidth);
  useEffect(() => {
    // Retain the admitted width so closing the sidebar does not snap the outer boundary.
    if (workspaceVisible && !workspaceModal && workspaceWidth !== Math.round(sizes.workspace)) setWorkspaceWidth(sizes.workspace);
  }, [workspaceVisible, workspaceModal, workspaceWidth, sizes.workspace, setWorkspaceWidth]);
  const navigation = <AppNavigation sidebarVisible={sidebarVisible} sidebarAvailable={sidebarAvailable} sidebarToggleRef={sidebarToggle} onToggleSidebar={() => wide ? setSidebarOpen(!sidebarOpen) : setSidebarDrawerOpen(open => !open)} />;
  const context = <AppSessionContext session={session} />;
  const sidebarExpanded = wide && sidebarVisible;
  const mainHeader = <AppTopBar className="h-full border-b-0 px-6 sm:px-6">{context}{!workspaceVisible ? <WorkspaceControls toggleRef={workspaceToggle} /> : null}</AppTopBar>;
  const modalHeader = <AppTopBar>{navigation}{context}{!workspaceVisible ? <WorkspaceControls toggleRef={workspaceToggle} /> : null}</AppTopBar>;
  const sidebarRegion = (wide && sidebarAvailable) || sidebarModal ? <AppSidebar modal={sidebarModal} visible={sidebarVisible} width={wide ? sizes.sidebar : Math.min(sidebarWidth, viewport.width - 56)} resizing={resizing} toggleRef={sidebarToggle} onClose={() => wide ? setSidebarOpen(false) : setSidebarDrawerOpen(false)} topBar={sidebarModal ? modalHeader : undefined}><SidebarContainer computer={computer} /></AppSidebar> : null;
  return <SwarmProvider sessionId={sessionId} nodeId={swarmNode}><div className="flex h-screen overflow-hidden bg-surface text-ink">
    <div className="h-full w-14 shrink-0"><ComputerRail /></div>
    <AppBusinessRegion inactive={workspaceModal} headerVisible={!choosingComputer && !agentsPage} sidebarExpanded={sidebarExpanded} sidebarWidth={sizes.sidebar} sidebarMax={sizes.sidebarMax} navigation={!sidebarModal ? navigation : undefined} mainHeader={!sidebarModal ? mainHeader : null} sidebar={wide ? sidebarRegion : null}>
      <AppMainContent key={`${scope}:${contentKey}`}>
        {choosingComputer ? <ComputerHomePage /> : <Outlet />}
      </AppMainContent>
    </AppBusinessRegion>
    {sidebarModal ? sidebarRegion : null}
    {hasWorkspace ? <RightWorkspace modal={workspaceModal} width={sizes.workspace} maxWidth={sizes.workspaceMax} toggleRef={workspaceToggle} /> : null}
  </div></SwarmProvider>;
}

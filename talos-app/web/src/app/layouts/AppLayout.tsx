import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Bot } from "lucide-react";
import { Navigate, Outlet, useLocation } from "react-router-dom";
import { useCanUseTalo } from "@/features/auth";
import { ComputerRail, useComputers, useSelectedComputerId, useProductScope, taloHasConversation, useManagedWorkerStatus } from "@/features/computers";
import { SidebarContainer } from "@/features/chat";
import { useAppStore } from "@/shared/store/app-store";
import { AppNavigation, AppSessionContext, AppTopBar, WorkspaceControls } from "./AppTopBar";
import { ComputerHomePage } from "@/pages/home/ComputerHomePage";
import { RightWorkspace } from "./RightWorkspace";
import { AppSidebar } from "./AppSidebar";
import { AppMainContent } from "./AppMainContent";
import { AppBusinessRegion } from "./AppBusinessRegion";
import { layoutWidths } from "./layout-sizing";
import { SidebarNavItem } from "@/widgets/sidebar/SidebarNavItem";
import { workspaceBelongsToScope, workspaceContextForPath } from "@/shared/store/workspace-state";
import { useDesktopBrowserWorkspace } from "@/features/web-preview";

/** Five areas: app navigation, rail, project/sidebar, route content, workspace. */
export function AppLayout() {
  const location = useLocation();
  const { selected: computer } = useComputers();
  const computerId = useSelectedComputerId();
  const scope = useProductScope();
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
  const taloPage = location.pathname === "/talo";
  const canUseTalo = useCanUseTalo();
  const talo = useManagedWorkerStatus(canUseTalo && taloPage && !computerId).status.data?.instance;
  const taloSessionId = taloPage && taloHasConversation(talo) ? talo.conversationSessionId : undefined;
  const setWorkspaceContext = useAppStore(state => state.setWorkspaceContext);
  useLayoutEffect(() => {
    if (location.pathname.startsWith("/settings") && useAppStore.getState().workspaceOwner?.scope === scope) return;
    const context = taloSessionId ? { kind: "session" as const, sessionId: taloSessionId } : workspaceContextForPath(location.pathname);
    setWorkspaceContext({ scope, context }, window.matchMedia("(min-width: 1024px)").matches);
  }, [scope, location.pathname, taloSessionId, setWorkspaceContext]);
  const choosingComputer = !computerId && !standalonePage && !location.pathname.startsWith("/sessions/") &&
    !taloSessionId;
  const contentKey = choosingComputer ? "chooser"
    : location.pathname.startsWith("/sessions/") ? "session"
    : taloPage ? "talo" : computerId ?? "pending";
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
  const sizes = layoutWidths(viewport.width - 56, wide && sidebarVisible, workspaceVisible && !workspaceModal, sidebarWidth, workspaceWidth);
  useEffect(() => {
    // Retain the admitted width so closing the sidebar does not snap the outer boundary.
    if (workspaceVisible && !workspaceModal && workspaceWidth !== Math.round(sizes.workspace)) setWorkspaceWidth(sizes.workspace);
  }, [workspaceVisible, workspaceModal, workspaceWidth, sizes.workspace, setWorkspaceWidth]);
  if (taloPage && !canUseTalo) return <Navigate replace to="/" />;

  const navigation = <AppNavigation sidebarVisible={sidebarVisible} sidebarAvailable={sidebarAvailable} sidebarToggleRef={sidebarToggle} onToggleSidebar={() => wide ? setSidebarOpen(!sidebarOpen) : setSidebarDrawerOpen(open => !open)} />;
  const context = <AppSessionContext />;
  const sidebarExpanded = wide && sidebarVisible;
  const mainHeader = <AppTopBar className="h-full border-b-0 px-6 sm:px-6">{context}{!workspaceVisible ? <WorkspaceControls toggleRef={workspaceToggle} /> : null}</AppTopBar>;
  const modalHeader = <AppTopBar>{navigation}{context}{!workspaceVisible ? <WorkspaceControls toggleRef={workspaceToggle} /> : null}</AppTopBar>;
  const taloEntry = canUseTalo ? <SidebarNavItem icon={<Bot size={16} aria-hidden="true" />} label="Talo" to="/talo" onClick={(event) => {
    if (!wide && event.button === 0 && !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey) setSidebarDrawerOpen(false);
  }} /> : undefined;
  const sidebarRegion = (wide && sidebarAvailable) || sidebarModal ? <AppSidebar modal={sidebarModal} visible={sidebarVisible} width={wide ? sizes.sidebar : Math.min(sidebarWidth, viewport.width - 56)} resizing={resizing} toggleRef={sidebarToggle} onClose={() => wide ? setSidebarOpen(false) : setSidebarDrawerOpen(false)} topBar={sidebarModal ? modalHeader : undefined}><SidebarContainer computer={computer} computerEntry={taloEntry} /></AppSidebar> : null;
  return <div className="flex h-screen overflow-hidden bg-surface text-ink">
    <div className="h-full w-14 shrink-0"><ComputerRail /></div>
    <AppBusinessRegion inactive={workspaceModal} headerVisible={!choosingComputer && !agentsPage} sidebarExpanded={sidebarExpanded} sidebarWidth={sizes.sidebar} sidebarMax={sizes.sidebarMax} navigation={!sidebarModal ? navigation : undefined} mainHeader={!sidebarModal ? mainHeader : null} sidebar={wide ? sidebarRegion : null}>
      <AppMainContent key={`${scope}:${contentKey}`}>
        {choosingComputer ? <ComputerHomePage /> : <Outlet />}
      </AppMainContent>
    </AppBusinessRegion>
    {sidebarModal ? sidebarRegion : null}
    {hasWorkspace ? <RightWorkspace modal={workspaceModal} width={sizes.workspace} maxWidth={sizes.workspaceMax} toggleRef={workspaceToggle} /> : null}
  </div>;
}

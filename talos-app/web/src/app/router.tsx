import { type ReactNode, lazy, Suspense } from "react";
import { Navigate, createBrowserRouter, createHashRouter, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";

import { AppLayout } from "@/app/layouts/AppLayout";
import { useConnectionSettings } from "@/features/connection";
import { apiErrorMessage } from "@/shared/i18n/apiErrorMessage";

const AgentsPage = lazy(() => import("@/pages/agents/AgentsPage").then(module => ({ default: module.AgentsPage })));

const AutomationPage = lazy(() => import("@/pages/automation/AutomationPage").then((module) => ({ default: module.AutomationPage })));

const ComputersPage = lazy(() => import("@/pages/computers/ComputersPage").then((module) => ({ default: module.ComputersPage })));

const TaloPage = lazy(() => import("@/pages/home/TaloPage").then((module) => ({ default: module.TaloPage })));

const ChatHomePage = lazy(() =>
  import("@/pages/chat/ChatHomePage").then((module) => ({ default: module.ChatHomePage })),
);
const ChatSessionPage = lazy(() =>
  import("@/pages/chat/ChatSessionPage").then((module) => ({ default: module.ChatSessionPage })),
);
const MemoryPage = lazy(() =>
  import("@/pages/memory/MemoryPage").then((module) => ({ default: module.MemoryPage })),
);
const FilesPage = lazy(() =>
  import("@/pages/files/FilesPage").then((module) => ({ default: module.FilesPage })),
);
const PluginsPage = lazy(() =>
  import("@/pages/plugins/PluginsPage").then((module) => ({ default: module.PluginsPage })),
);
const SettingsPage = lazy(() =>
  import("@/pages/settings/SettingsPage").then((module) => ({ default: module.SettingsPage })),
);
const AuthPage = lazy(() =>
  import("@/pages/auth/AuthPage").then((module) => ({ default: module.AuthPage })),
);

function RequireAuth({ children }: { children: ReactNode }) {
  const { t } = useTranslation("common");
  const { connection } = useConnectionSettings();
  const location = useLocation();
  if (connection.authError) {
    return <div role="alert" className="m-8 rounded-xl border border-danger/30 p-6 text-danger">
      {apiErrorMessage(connection.authError)}
      <button className="ml-4 underline" onClick={() => window.location.reload()}>{t("retryNow")}</button>
    </div>;
  }
  if (connection.authStatus === "loading" || connection.authStatus === "unknown") {
    return <AuthLoading />;
  }
  if (connection.authStatus !== "authenticated" && connection.authStatus !== "open") {
    const next = `${location.pathname}${location.search}${location.hash}`;
    return <Navigate replace to={`/auth/login?next=${encodeURIComponent(next)}`} />;
  }
  return <>{children}</>;
}

function AuthLoading() {
  const { t } = useTranslation("common");
  return <div className="flex h-screen items-center justify-center text-sm text-muted">{t("loading")}</div>;
}

function withSuspense(element: ReactNode) {
  function LoadingFallback() {
    const { t } = useTranslation("common");
    return <div className="p-8 text-sm text-muted">{t("loading")}</div>;
  }

  return <Suspense fallback={<LoadingFallback />}>{element}</Suspense>;
}

const isDesktopBuild = import.meta.env.VITE_TALOS_DESKTOP === "1";
const createRouter = isDesktopBuild ? createHashRouter : createBrowserRouter;

export const router = createRouter([
  {
    path: "/auth",
    element: <Navigate replace to="/auth/login" />,
  },
  {
    path: "/auth/login",
    element: withSuspense(<AuthPage />),
  },
  {
    path: "/auth/logout",
    element: withSuspense(<AuthPage />),
  },
  {
    path: "/",
    element: <RequireAuth>{<AppLayout />}</RequireAuth>,
    children: [
      { path: "agents", element: withSuspense(<AgentsPage />) },
      { path: "agents/:nodeId/:agentId", element: withSuspense(<AgentsPage />) },
      { path: "automation", element: withSuspense(<AutomationPage />) },
      { path: "computers", element: withSuspense(<ComputersPage />) },
      { path: "talo", element: withSuspense(<TaloPage />) },
      {
        index: true,
        element: withSuspense(<ChatHomePage />),
      },
      {
        path: "sessions/:sessionId",
        element: withSuspense(<ChatSessionPage />),
      },
      {
        path: "memory",
        element: withSuspense(<MemoryPage />),
      },
      {
        path: "files",
        element: withSuspense(<FilesPage />),
      },
      {
        path: "plugins",
        element: withSuspense(<PluginsPage />),
      },
      {
        path: "settings",
        element: withSuspense(<SettingsPage />),
      },
      {
        path: "settings/:section",
        element: withSuspense(<SettingsPage />),
      },
    ],
  },
]);

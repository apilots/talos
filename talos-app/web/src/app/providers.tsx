import { QueryClientProvider } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { RouterProvider } from "react-router-dom";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";

import { getDesktopBridge } from "@/shared/api/desktop-client";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { connectionScope } from "@/shared/store/connection-scope";
import { useAuthBootstrap } from "@/features/auth";
import { productQueries as queryClient } from "@/shared/api/computer-queries";
import { router } from "@/app/router";
import { useAppStore } from "@/shared/store/app-store";
import { i18n } from "@/shared/i18n/setup";
import { useAppIconEffects } from "@/shared/app-icons/useAppIconEffects";

export function AppProviders() {
  const uiTheme = useAppStore((state) => state.uiTheme);
  const locale = useAppStore((state) => state.locale);
  useTranslation();
  useAuthBootstrap();
  useAppIconEffects();
  useEffect(() => {
    let restartingScope: string | undefined;
    return getDesktopBridge()?.onRuntimeState?.((desktopRuntimeState) => {
      const { connection, setConnection } = useAppStore.getState();
      const scope = connectionScope(connection);
      setConnection({ desktopRuntimeState });
      if (desktopRuntimeState.kind === "restarting") restartingScope = scope;
      if (desktopRuntimeState.kind !== "ready" || restartingScope === undefined) return;
      const sameAccount = restartingScope === scope;
      restartingScope = undefined;
      if (!sameAccount) return;
      // IPC rejects outstanding reads as InternalError when app-server exits.
      // Reuse the mounted Session observer's passive read after the handshake.
      void queryClient.refetchQueries({
        queryKey: ["talos", scope],
        type: "active",
        predicate: ({ queryKey, state: { error } }) => {
          if (queryKey[2] !== "session" && queryKey[2] !== "session-history") return false;
          if (error instanceof TalosApiError && error.apiError.localization) return false;
          return isServiceUnavailable(error) ||
            (error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.InternalError);
        },
      }, { cancelRefetch: false });
    });
  }, []);

  useEffect(() => useAppStore.subscribe((state, previous) => {
    if (connectionScope(state.connection) !== connectionScope(previous.connection)) {
      // Clear the previous actor before React mounts observers for the next actor.
      void queryClient.cancelQueries({ queryKey: ["talos"] });
      queryClient.removeQueries({ queryKey: ["talos"] });
    }
  }), []);

  useEffect(() => {
    document.documentElement.dataset.theme = uiTheme;
  }, [uiTheme]);

  useEffect(() => {
    document.documentElement.lang = locale;
    void i18n.changeLanguage(locale);
  }, [locale]);

  return (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  );
}

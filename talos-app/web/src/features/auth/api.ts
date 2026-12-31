import type { AppProtocol } from "@talos/sdk-core";
import { unwrapTalosApiResponse } from "@talos/sdk-core";
import { createBrowserTalosClient, type GatewayHealth, type UserDto } from "@talos/sdk-browser";
import { createElectronAppServerClient, getDesktopServerInfo } from "@talos/sdk-app-server/desktop";

import { getTalosClient } from "@/shared/api/client";
import { resolveServerBaseUrl } from "@/shared/api/server-base-url";
import { getDesktopBridge, isDesktopRuntime } from "@/shared/api/desktop-client";
import { clearWebAuthToken } from "./web-auth-session";

export interface HealthResponse extends Omit<GatewayHealth, "cloud_auth_url"> {
  desktopComputer?: AppProtocol.DesktopComputerIdentityResponse;
  cloud_auth_url?: string | null;
}

function webAuthClient({ token, baseUrl = resolveServerBaseUrl() }: { token?: string; baseUrl?: string } = {}) {
  return createBrowserTalosClient({
    baseUrl: new URL("/", baseUrl).toString(),
    getToken: () => token,
  });
}

const envCloudAuthUrl = import.meta.env.VITE_TALOS_CLOUD_AUTH_URL;

export async function logoutUser(): Promise<void> {
  try {
    await getTalosClient().auth.logout();
  } finally {
    if (isDesktopRuntime()) {
      await clearDesktopCloudSession();
    } else {
      clearWebAuthToken();
    }
  }
}

export async function getCurrentUser(): Promise<UserDto> {
  const response = await getTalosClient().user.current();
  return response.user;
}

export async function getCurrentUserWithToken(accessToken: string): Promise<UserDto> {
  const bridge = getDesktopBridge();
  if (bridge) {
    const response = await bridge.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, {
      actorCredentials: { credential: { type: "existing_session_token", token: accessToken } },
    });
    return unwrapTalosApiResponse<AppProtocol.UserCurrentResponse>(response).user;
  }
  return (await webAuthClient({ token: accessToken }).user.current()).user;
}

export async function getGatewayHealth(): Promise<HealthResponse> {
  if (isDesktopRuntime()) {
    const bridge = getDesktopBridge();
    if (!bridge) {
      throw new Error("Desktop runtime bridge is not available.");
    }
    const serverInfo = await getDesktopServerInfo(bridge);
    const desktopComputer = await createElectronAppServerClient(bridge).desktop.computerIdentity();
    return {
      desktopComputer,
      status: "ok",
      service: serverInfo.name,
      timestamp: new Date().toISOString(),
      auth_enabled: serverInfo.auth_enabled,
      cloud_auth_url: serverInfo.cloud_auth_url,
    };
  }

  return readGatewayHealth(resolveServerBaseUrl());
}

export async function readGatewayHealth(baseUrl: string, signal?: AbortSignal): Promise<HealthResponse> {
  return webAuthClient({ baseUrl }).health(signal);
}

export async function getCloudAuthUrl(): Promise<string> {
  const health = await getGatewayHealth();
  const configured = health.cloud_auth_url?.trim() || envCloudAuthUrl?.trim();
  if (!configured) {
    throw new Error("Cloud auth URL is not configured.");
  }
  return configured;
}

export type CloudLoginStartResponse = AppProtocol.CloudLoginStartResponse;
export type CloudLoginStatusResponse = AppProtocol.CloudLoginStatusResponse;

export async function startCloudLogin(): Promise<CloudLoginStartResponse> {
  if (isDesktopRuntime()) {
    const bridge = getDesktopBridge();
    if (!bridge) {
      throw new Error("Desktop runtime bridge is not available.");
    }
    return unwrapTalosApiResponse<CloudLoginStartResponse>(await bridge.invoke<CloudLoginStartResponse>("auth/login/start", {
      client_name: "Talos Desktop",
      client_kind: "desktop",
    }));
  }

  return webAuthClient().auth.login.start({ client_name: "Talos Web", client_kind: "web" });
}

export async function getCloudLoginStatus(loginId: string): Promise<CloudLoginStatusResponse> {
  if (isDesktopRuntime()) {
    const bridge = getDesktopBridge();
    if (!bridge) {
      throw new Error("Desktop runtime bridge is not available.");
    }
    return unwrapTalosApiResponse<CloudLoginStatusResponse>(await bridge.invoke<CloudLoginStatusResponse>("auth/login/status", {
      login_id: loginId,
    }));
  }

  return webAuthClient().auth.login.status({ login_id: loginId });
}

export async function readDesktopCloudSession(): Promise<AppProtocol.AuthSessionSnapshot | null> {
  if (!isDesktopRuntime()) {
    return null;
  }
  const bridge = getDesktopBridge();
  if (!bridge) {
    return null;
  }
  const response = await bridge.invoke<AppProtocol.AuthSessionReadResponse>(
    "auth/session/read",
    {},
  );
  return unwrapTalosApiResponse<AppProtocol.AuthSessionReadResponse>(response).session;
}

export async function clearDesktopCloudSession(): Promise<void> {
  if (!isDesktopRuntime()) {
    return;
  }
  const bridge = getDesktopBridge();
  if (!bridge) {
    return;
  }
  unwrapTalosApiResponse(await bridge.invoke("auth/session/clear", {}));
}

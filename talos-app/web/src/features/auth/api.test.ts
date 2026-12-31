// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { getCloudLoginStatus, getCurrentUserWithToken, getGatewayHealth, logoutUser, readGatewayHealth, startCloudLogin } from "./api";
import {
  resetTalosClientFactory,
  setTalosClientFactory,
  type TalosWebClient,
} from "@/shared/api/client";

describe("auth api", () => {
  beforeEach(() => {
    window.sessionStorage.clear();
  });

  afterEach(() => {
    resetTalosClientFactory();
    vi.restoreAllMocks();
  });

  it("clears the browser token after logout", async () => {
    window.sessionStorage.setItem("talos-web-auth-token", "web-token");
    const logout = vi.fn().mockResolvedValue(undefined);
    setTalosClientFactory(() => ({ auth: { logout } } as unknown as TalosWebClient));

    await logoutUser();

    expect(logout).toHaveBeenCalledTimes(1);
    expect(window.sessionStorage.getItem("talos-web-auth-token")).toBeNull();
  });

  it.each([
    ["health", () => getGatewayHealth()],
    ["current user", () => getCurrentUserWithToken("token")],
    ["login start", () => startCloudLogin()],
    ["login status", () => getCloudLoginStatus("login-1")],
  ] as const)("isolates malformed %s response diagnostics", async (_name, request) => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("SECRET_AUTH_BODY"));
    await expect(request()).rejects.toMatchObject({
      code: "internalError",
      message: "The backend returned invalid JSON.",
      cause: expect.any(SyntaxError) as unknown,
    });
  });

  it("probes the configured origin without credentials and forwards cancellation", async () => {
    const { signal } = new AbortController();
    const health = { status: "ok", service: "talos", auth_enabled: true };
    const request = vi.spyOn(globalThis, "fetch").mockResolvedValue(Response.json(health));
    await expect(readGatewayHealth("https://control.example/settings", signal)).resolves.toEqual(health);
    expect(request).toHaveBeenCalledWith("https://control.example/health", expect.objectContaining({
      signal, credentials: "omit", cache: "no-store", headers: { Accept: "application/json" },
    }));
  });

  it("unwraps successful HTTP authentication responses", async () => {
    const user = {
      user_id: "usr_1",
      username: "cloud-user",
      email: "cloud-user@example.com",
      role: "user" as const,
      type: "free" as const,
      disabled: false,
      created_at: 1,
      updated_at: 1,
    };
    const request = vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(JSON.stringify({ status: "success", data: { user } })))
      .mockResolvedValueOnce(new Response(JSON.stringify({
        status: "success",
        data: {
          login_id: "login-1",
          login_url: "https://cloud.talos.love/device",
          user_code: "ABCD-EFGH",
          expires_at_ms: 2,
          interval_ms: 1,
        },
      })))
      .mockResolvedValueOnce(new Response(JSON.stringify({
        status: "success",
        data: { status: "authenticated", user, access_token: "token", token_type: "Bearer" },
      })));

    await expect(getCurrentUserWithToken("token")).resolves.toEqual(user);
    await expect(startCloudLogin()).resolves.toMatchObject({ login_id: "login-1" });
    await expect(getCloudLoginStatus("login/1")).resolves.toMatchObject({
      status: "authenticated",
      access_token: "token",
    });
    const [account, start, status] = request.mock.calls;
    expect(account[1]?.headers).toMatchObject({ Authorization: "Bearer token" });
    expect(start[1]?.body).toBe(JSON.stringify({ client_name: "Talos Web", client_kind: "web" }));
    expect(status[0]).toEqual(expect.stringMatching(/login_id=login%2F1$/));
    for (const [, init] of [start, status]) {
      expect(init?.credentials).toBe("omit");
      expect(new Headers(init?.headers).has("Authorization")).toBe(false);
    }
  });
});

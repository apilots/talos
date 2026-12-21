// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { SettingsPage } from "./SettingsPage";

const useSettingsPageMock = vi.fn<typeof buildSettingsState>();
const managementPermission = vi.fn<typeof import("@/features/computers").useCanManageComputer>();

vi.mock("@/features/contributors", () => ({
  ContributorsEmbedView: () => <div>Contributors content</div>,
}));

vi.mock("@/features/settings", async () => {
  const actual = await vi.importActual<typeof import("@/features/settings")>("@/features/settings");
  return {
    ...actual,
    SettingsPersonalizationSection: () => <div>Personalization content</div>,
    SettingsAppearanceSection: () => <div>Appearance content</div>,
    SettingsGeneralSection: () => <div>General content</div>,
    SettingsMcpServersSection: () => <div>MCP servers content</div>,
    SettingsModelsSection: () => <div>Models content</div>,
    SettingsProfileSection: () => <div>Profile content</div>,
    SettingsRuntimeSection: () => <div>Runtime content</div>,
    SettingsServerSection: () => <div>Advanced content</div>,
    SettingsWebSearchSection: () => <div>Web Search content</div>,
    useSettingsPage: () => useSettingsPageMock(),
  };
});

function buildSettingsState(
  authStatus: "authenticated" | "open" = "authenticated",
  authRole: "user" | "admin" = "user",
) {
  return {
    connection: {
      authStatus,
      authToken: authStatus === "authenticated" ? "cloud-token" : "",
      authRole,
      accountType: "Pro",
      authUsername: authRole,
      userId: `${authRole}-1`,
    },
    setConnection: vi.fn(),
    uiTheme: "light",
    setUiTheme: vi.fn(),
    locale: "en",
    setLocale: vi.fn(),
    draft: {},
    setDraft: vi.fn(),
    desktopNotifications: true,
    setDesktopNotifications: vi.fn(),
    models: { refetch: vi.fn() },
  };
}

function renderSettings(
  initialEntry: string,
  authStatus: "authenticated" | "open" = "authenticated",
  authRole: "user" | "admin" = "user",
  ownsComputer: ReturnType<typeof managementPermission> = true,
) {
  managementPermission.mockReturnValue(ownsComputer);
  useSettingsPageMock.mockReturnValue(buildSettingsState(authStatus, authRole));
  return render(
    <MemoryRouter initialEntries={[initialEntry]}>
      <Routes>
        <Route element={<SettingsPage />} path="/settings" />
        <Route element={<SettingsPage />} path="/settings/:section" />
      </Routes>
    </MemoryRouter>,
  );
}

describe("SettingsPage", () => {
  afterEach(() => {
    cleanup();
  });

  it.each(["models", "agent-providers", "web-search"])("offers retry in place for a failed %s ownership check", (section) => {
    const onRetry = vi.fn();
    renderSettings(`/settings/${section}`, "authenticated", "user", { error: new TypeError("Offline"), onRetry, pending: false });
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.getByRole("link", { name: "General" })).toBeTruthy();
    expect(screen.queryByText("Profile content")).toBeNull();
    expect(screen.queryByText("Models content")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry now" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it("renders the routed section content", () => {
    renderSettings("/settings/models", "authenticated", "admin");

    expect(screen.getByText("Models content")).toBeTruthy();
    expect(screen.getByText("Personalization")).toBeTruthy();
  });

  it("only marks the exact routed settings item as current for regular users", () => {
    renderSettings("/settings/personalization");

    expect(screen.getByRole("link", { name: "General" }).getAttribute("aria-current")).toBeNull();
    expect(screen.getByRole("link", { name: "Personalization" }).getAttribute("aria-current")).toBe("page");
  });

  it("allows admin users to access their personalization settings", () => {
    renderSettings("/settings/personalization", "authenticated", "admin");

    expect(screen.getByText("Personalization content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Personalization" }).getAttribute("aria-current")).toBe("page");
  });

  it("shows model settings for regular authenticated local users", () => {
    renderSettings("/settings");

    expect(screen.getByText("Profile content")).toBeTruthy();
    expect(screen.getByText("Models")).toBeTruthy();
    expect(screen.queryByText("Private")).toBeNull();
  });

  it("does not expose disconnected global permission controls", () => {
    renderSettings("/settings");

    expect(screen.queryByRole("link", { name: "Files & Permissions" })).toBeNull();
  });

  it("renders the mcp servers settings section", () => {
    renderSettings("/settings/mcp-servers");

    expect(screen.getByText("MCP servers content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "MCP servers" }).getAttribute("aria-current")).toBe("page");
  });

  it("renders the server settings section", () => {
    renderSettings("/settings/server");

    expect(screen.getByText("Advanced content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Server" }).getAttribute("aria-current")).toBe("page");
  });

  it("shows Runtime to a Server administrator who does not own the selected Computer", () => {
    renderSettings("/settings/runtime", "authenticated", "admin", false);

    expect(screen.getByText("Runtime content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Runtime" }).getAttribute("aria-current")).toBe("page");
  });

  it.each([
    ["authenticated", "user"],
    ["open", "admin"],
  ] as const)("hides Runtime in %s mode with role %s", (status, role) => {
    renderSettings("/settings/runtime", status, role, true);

    expect(screen.getByText("Profile content")).toBeTruthy();
    expect(screen.queryByText("Runtime content")).toBeNull();
    expect(screen.queryByRole("link", { name: "Runtime" })).toBeNull();
  });

  it("renders the web search settings section", () => {
    renderSettings("/settings/web-search", "authenticated", "admin");

    expect(screen.getByText("Web Search content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Web Search" }).getAttribute("aria-current")).toBe("page");
  });

  it("shows config management when Cloud authentication is disabled", () => {
    renderSettings("/settings/models", "open", "user");

    expect(screen.getByText("Models content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Models" }).getAttribute("aria-current")).toBe("page");
  });

  it("redirects users who do not own the selected Computer away from config management sections", () => {
    renderSettings("/settings/web-search", "authenticated", "user", false);

    expect(screen.getByText("Profile content")).toBeTruthy();
    expect(screen.queryByText("Web Search content")).toBeNull();
  });

  it("allows a regular owner to configure Models and Web Search in Cloud mode", () => {
    renderSettings("/settings/models", "authenticated", "user");
    expect(screen.getByText("Models content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Web Search" })).toBeTruthy();
  });

  it("renders the general settings section", () => {
    renderSettings("/settings/general", "authenticated", "user");

    expect(screen.getByRole("link", { name: "Models" })).toBeTruthy();
    expect(screen.getByText("General content")).toBeTruthy();
  });

  it("redirects the removed account page to the settings profile", () => {
    renderSettings("/settings/account", "authenticated", "admin");

    expect(screen.getByText("Profile content")).toBeTruthy();
    expect(screen.queryByText("Account content")).toBeNull();
  });

  it("renders the standalone contributors section in settings", () => {
    renderSettings("/settings/contributors", "authenticated", "user", false);

    expect(screen.getByText("Contributors content")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Contributors" }).getAttribute("aria-current")).toBe("page");
  });
});

vi.mock("@/features/computers", async () => ({
  ...await import("@/features/computers/ComputerDirectoryError"),
  ComputerContext: () => null,
  useCanManageComputer: () => managementPermission(),
}));

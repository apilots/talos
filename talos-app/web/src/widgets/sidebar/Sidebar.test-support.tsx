import { render } from "@testing-library/react";
import { useState, type ComponentProps } from "react";
import { MemoryRouter } from "react-router-dom";
import { vi } from "vitest";

import "@/shared/i18n/setup";
import { Sidebar } from "./Sidebar";
import type { SidebarProjectGroup } from "./SidebarProjectSection";
import type { SidebarSessionItem } from "./SidebarSessionRow";

export const now = 1_725_000_000;

export function session(id: string, label: string, projectId?: string | null): SidebarSessionItem {
  return {
    id,
    label,
    status: "done",
    model: "gpt-5.5",
    projectId,
    createdAt: now,
    lastActivityAt: now,
  };
}

export const projectGroups: SidebarProjectGroup[] = [
  {
    project: {
      id: "project-talos",
      name: "talos",
      directory: "/Users/test/talos",
      createdAt: now,
      updatedAt: now,
      origin: "server",
      sessionCount: 2,
    },
    sessions: [
      session("project-session-1", "Review API design", "project-talos"),
      session("project-session-2", "Package server module", "project-talos"),
    ],
  },
];

export function createSessions(count: number, projectId?: string | null) {
  return Array.from({ length: count }, (_, index) =>
    session(
      `${projectId ?? "chat"}-${index + 1}`,
      `${projectId ? "Project" : "Chat"} session ${index + 1}`,
      projectId,
    ),
  );
}

export function renderSidebar(overrides: Partial<ComponentProps<typeof Sidebar>> = {}, routerPath = "/") {
  const props = {
    chats: [session("chat-1", "Compare JSON-GRPC and WebSocket", null)],
    connection: {
      authStatus: "authenticated" as const,
      authRole: "user" as const,
      accountType: "Pro" as const,
      authUsername: "user",
      userId: "user-1",
    },
    currentPath: "/sessions/project-session-1",
    onCreateProjectThread: vi.fn(),
    onCreateThread: vi.fn(),
    onLogout: vi.fn(),
    onDeleteSession: vi.fn(),
    onRemoveProject: vi.fn(),
    onRenameProject: vi.fn(),
    onSelectThread: vi.fn(),
    projectGroups,
    ...overrides,
  };

  function TestSidebar() {
    const [groups, setGroups] = useState(props.projectGroups);
    return <Sidebar {...props} projectGroups={groups.map(group => ({
      ...group,
      onOpenChange: expanded => {
        group.onOpenChange?.(expanded);
        setGroups(current => current.map(item => item === group ? { ...item, expanded } : item));
      },
    }))} />;
  }

  return {
    ...render(
      <MemoryRouter initialEntries={[routerPath]}>
        <TestSidebar />
      </MemoryRouter>,
    ),
    props,
  };
}

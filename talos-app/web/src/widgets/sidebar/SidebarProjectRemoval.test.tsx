// @vitest-environment jsdom

import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { TalosApiError } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";

import { projectGroups, renderSidebar } from "./Sidebar.test-support";

describe("Sidebar project removal", () => {
  afterEach(() => {
    cleanup();
  });

  it("removes a project from the project actions dialog", async () => {
    const { props } = renderSidebar();

    fireEvent.click(screen.getByRole("button", { name: "Project actions" }));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    fireEvent.click(screen.getByRole("button", { name: /^Remove$/ }));

    await waitFor(() => {
      expect(props.onRemoveProject).toHaveBeenCalledWith("project-talos");
    });
  });

  it.each([
    [new TypeError("Disconnected"), "The computer did not confirm removal."],
    [new TalosApiError({ code: "timeout", message: "Timeout", localization: null }), "The computer did not confirm removal."],
    [new TalosApiError({ code: "conflict", message: "Active session", localization: null }), "Could not remove the project. Active session"],
  ] as const)("keeps the project and allows a retry after %s", async (error, expected) => {
    const onRemoveProject = vi.fn().mockRejectedValueOnce(error).mockResolvedValueOnce(undefined);
    renderSidebar({ onRemoveProject });
    fireEvent.click(screen.getByRole("button", { name: "Project actions" }));
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    const dialog = within(screen.getByRole("dialog", { name: "Remove talos?" }));
    fireEvent.click(dialog.getByRole("button", { name: "Remove" }));
    expect((await dialog.findByRole("alert")).textContent).toContain(expected);
    expect(screen.getByText("talos")).toBeTruthy();
    expect(onRemoveProject).toHaveBeenCalledExactlyOnceWith("project-talos");
    fireEvent.click(dialog.getByRole("button", { name: "Retry now" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(onRemoveProject.mock.calls).toEqual([["project-talos"], ["project-talos"]]);
  });

  it.each([
    ["project-talos", ""],
    ["talos", "/Users/test/talos"],
  ])("offers only removal for a pending project named %s", async (name, directory) => {
    const group = projectGroups[0];
    const { props } = renderSidebar({
      projectGroups: [{ ...group, project: { ...group.project, name, directory, status: { state: "missing", reason: null } } }],
    });
    fireEvent.click(screen.getByText(`Removal pending · ${name}`));
    expect(screen.queryByText("Review API design")).toBeNull();
    expect(screen.queryByRole("button", { name: /New chat in project|Expand project|Project actions/ })).toBeNull();
    expect(props.onCreateProjectThread).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Remove" }));
    const dialog = screen.getByRole("dialog", { name: `Remove ${name}?` });
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(props.onRemoveProject).toHaveBeenCalledExactlyOnceWith("project-talos"));
  });
});

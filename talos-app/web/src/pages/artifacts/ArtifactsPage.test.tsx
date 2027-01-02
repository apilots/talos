// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient } from "@tanstack/react-query";
import { MemoryRouter } from "react-router-dom";
import { ArtifactCollection, FileDetails } from "@/features/artifacts";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import "@/shared/i18n/setup";
import { ArtifactsPage } from "./ArtifactsPage";

const api = vi.hoisted(() => ({
  capabilities: vi.fn(), list: vi.fn(), read: vi.fn(), update: vi.fn(), upload: vi.fn(), publications: vi.fn(),
}));
vi.mock("@/shared/api/client", async original => ({
  ...await original<typeof import("@/shared/api/client")>(),
  getTalosClient: () => ({
    capabilities: { read: api.capabilities },
    artifacts: { list: api.publications }, files: api, projects: { list: () => ({ projects: [] }) },
  }),
}));

const file = {
  fileId: "report", originalFilename: "report.pdf", mimeType: "application/pdf", tags: ["forest"],
  metadata: {}, sizeBytes: 200, createdAt: 1776393847, updatedAt: 1776393847, scope: { type: "personal" },
};
const entry = { file, artifactId: "a", revision: 3, createdAt: file.createdAt, status: "saved",
  projectState: "none", origin: { sessionId: "design" } };

beforeEach(() => {
  vi.clearAllMocks();
  api.capabilities.mockResolvedValue({
    relay: true,
    sessionArtifacts: false,
    computerRoutes: { versions: [1], lanDirectVersions: [1] },
  });
  api.publications.mockResolvedValue({ data: [entry], nextCursor: null });
  api.list.mockResolvedValue({ data: [file], nextCursor: null });
  api.read.mockResolvedValue({ file });
  api.upload.mockResolvedValue({ file });
  api.update.mockResolvedValue({ file: { ...file, tags: ["sunset"] } });
  useAppStore.getState().setWorkspaceContext({ scope: connectionScope(useAppStore.getState().connection), context: { kind: "files" } }, true);
});
afterEach(() => { cleanup(); useAppStore.setState(useAppStore.getInitialState()); });

it("keeps the next page accessible when filtering a project and opens a registered file on its Computer", async () => {
  api.capabilities.mockRejectedValueOnce(new Error("Unavailable"));
  api.publications.mockResolvedValueOnce({ data: [{ ...entry, artifactId: "gone", status: "deleted", file: null }], nextCursor: "next" });
  render(<MemoryRouter initialEntries={["/files?computerId=remote&projectId=atlas"]}><ArtifactsPage /></MemoryRouter>, { wrapper: createQueryWrapper() });
  await screen.findByRole("alert");
  expect(screen.getByRole("button", { name: "Artifacts" })).toHaveAttribute("aria-pressed", "true");
  fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
  await screen.findByText(/Deleted file/);
  fireEvent.change(screen.getByRole("searchbox"), { target: { value: "forest" } });
  expect(screen.getByText(/Search currently covers/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Load more" }));
  const report = await screen.findByRole("button", { name: "report.pdf" });
  expect(api.publications).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: "next", projectId: "atlas" }));
  fireEvent.click(report);
  expect(useAppStore.getState().workspaceWindows).toContainEqual({ kind: "file", fileId: "report", nodeId: "remote" });
  fireEvent.click(screen.getByRole("button", { name: "List view" }));
  expect(screen.getByRole("button", { name: "report.pdf" })).toBeVisible();
});

it("keeps ALL available on a direct host without publications", async () => {
  api.capabilities.mockResolvedValueOnce({ relay: false, sessionArtifacts: false });
  render(<MemoryRouter initialEntries={["/files?view=artifacts"]}><ArtifactsPage /></MemoryRouter>, { wrapper: createQueryWrapper() });
  await screen.findByText("report.pdf");
  expect(screen.getByRole("button", { name: "ALL" })).toHaveAttribute("aria-pressed", "true");
  expect(screen.getByRole("button", { name: "Artifacts" })).toBeDisabled();
});

it("asks to reopen an unresolved Session on its Computer even when another Computer is selected", () => {
  const scope = connectionScope(useAppStore.getState().connection);
  useAppStore.setState({ selectedComputers: { [scope]: "unrelated" } });
  render(<MemoryRouter initialEntries={["/files?sessionId=design"]}>
    <ArtifactsPage /><FileDetails scope={scope} fileId="report" sessionId="design" />
  </MemoryRouter>, { wrapper: createQueryWrapper() });
  expect(screen.getAllByRole("alert").map(alert => alert.textContent)).toEqual([
    expect.stringContaining("Reopen Artifacts"), expect.stringContaining("Reopen Artifacts"),
  ]);
  expect(api.list).not.toHaveBeenCalled();
  expect(api.read).not.toHaveBeenCalled();
  expect(api.publications).not.toHaveBeenCalled();
});

it("switches a successful personal upload from session publications to all files", async () => {
  const cache = new QueryClient();
  const scope = connectionScope(useAppStore.getState().connection);
  cache.setQueryData(["talos", scope, "session", "design"], { session: { nodeId: "remote" } });
  const { container } = render(<MemoryRouter initialEntries={["/files?sessionId=design&view=artifacts"]}><ArtifactsPage /></MemoryRouter>, { wrapper: createQueryWrapper(cache) });
  await screen.findByText("report.pdf");
  fireEvent.change(container.querySelector("input[type=file]")!, { target: { files: [new File(["PDF"], "report.pdf")] } });
  await waitFor(() => expect(api.list).toHaveBeenCalledWith({ limit: 50 }));
  expect(screen.getByRole("button", { name: "ALL" })).toHaveAttribute("aria-pressed", "true");
});

it("shares the scoped panel and preserves the Computer when opening the library", async () => {
  render(<MemoryRouter><ArtifactCollection compact sessionId="design" nodeId="local" /></MemoryRouter>, { wrapper: createQueryWrapper() });
  await screen.findByText("report.pdf");
  expect(screen.getByRole("link", { name: "View in library" })).toHaveAttribute("href", "/files?computerId=local&sessionId=design");
  const all = screen.getByRole("button", { name: "ALL" });
  const artifacts = await screen.findByRole("button", { name: /Artifacts/ });
  expect(all).toHaveAttribute("aria-pressed", "true");
  const attachments = screen.getByRole("button", { name: "Attachments" });
  expect(all.nextElementSibling).toBe(attachments);
  expect(attachments.nextElementSibling).toBe(artifacts);
  fireEvent.click(attachments);
  await waitFor(() => expect(api.list).toHaveBeenCalledWith({ sessionId: "design", limit: 50, attachmentsOnly: true }));
  expect(screen.getByRole("link", { name: "View in library" })).toHaveAttribute("href", "/files?computerId=local&sessionId=design&view=attachments");
  expect(api.list).toHaveBeenCalledWith({ sessionId: "design", limit: 50 });
  fireEvent.click(artifacts);
  expect(screen.getByRole("link", { name: "View in library" })).toHaveAttribute("href", "/files?computerId=local&sessionId=design&view=artifacts");
});

it("edits a published file and opens the shared preview while retaining its origin", async () => {
  const scope = connectionScope(useAppStore.getState().connection);
  const cache = new QueryClient();
  api.publications.mockResolvedValueOnce({ data: [] });
  cache.setQueryData(["talos", scope, "session", "reused"], { session: { nodeId: "remote" } });
  render(<MemoryRouter><ArtifactsPage /><FileDetails scope={scope} fileId="report" sessionId="reused" /></MemoryRouter>, { wrapper: createQueryWrapper(cache) });
  await screen.findByRole("button", { name: "Edit information" });
  await waitFor(() => expect(api.publications).toHaveBeenCalledWith(expect.objectContaining({ fileId: "report", sessionId: undefined })));
  await cache.refetchQueries({ queryKey: ["talos", scope, "files"] });
  await screen.findByText("v3");
  expect(screen.getByRole("link", { name: /design/ })).toHaveAttribute("href", "/sessions/design?computerId=remote");
  cache.setQueryData(["talos", scope, "session", "design", "remote"], { session: { title: "Design notes" } });
  await screen.findByRole("link", { name: /Design notes/ });
  fireEvent.click(screen.getByRole("button", { name: "Edit information" }));
  fireEvent.change(screen.getByLabelText("Tags"), { target: { value: "sunset" } });
  fireEvent.change(screen.getByLabelText("Metadata"), { target: { value: '{"edition":"01"}' } });
  fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
  await waitFor(() => expect(api.update).toHaveBeenCalledWith({ fileId: "report", tags: ["sunset"], metadata: { edition: "01" } }));
  await screen.findByText("v3");
  fireEvent.click(screen.getByRole("button", { name: "Open file" }));
  expect(useAppStore.getState().workspaceWindows).toContainEqual({ kind: "file", fileId: "report", nodeId: "remote" });
  api.publications.mockResolvedValue({ data: [] });
  api.list.mockRejectedValueOnce(new Error("Permission denied"));
  await cache.refetchQueries({ queryKey: ["talos", scope, "files"] });
  await screen.findByRole("alert");
  expect(screen.queryByRole("link", { name: /Design notes/ })).toBeNull();
  expect(screen.queryByRole("article")).toBeNull();
});

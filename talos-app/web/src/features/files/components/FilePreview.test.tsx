// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { useState } from "react";
import type { FilePreviewPosition } from "@/shared/store/workspace-window";
import "@/shared/i18n/setup";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resolvePreviewResourcePath, TalosApiError, type FilePreviewDescriptor, type FilePreviewSource } from "@talos/sdk-core";
import { useAppStore } from "@/shared/store/app-store";
import { FilePreview } from "./FilePreview";

const api = vi.hoisted(() => ({ prepare: vi.fn(), content: vi.fn(), readBytes: vi.fn(), close: vi.fn(), resourceUrl: vi.fn(), openResource: vi.fn(), download: vi.fn() }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: (target?: unknown) => ({ files: { preview: { ...api, content: target ? api.content : vi.fn(), readBytes: target ? api.readBytes : vi.fn(), resolvePath: resolvePreviewResourcePath } } }) }));
vi.mock("@/shared/lib/open-resource", async importOriginal => ({ ...await importOriginal<typeof import("@/shared/lib/open-resource")>(), openResource: api.openResource }));
vi.mock("../hooks/useFileContent", () => ({ downloadFile: api.download }));
vi.mock("./PdfPreview", () => ({ default: () => <p>Converted document</p> }));
const descriptor: FilePreviewDescriptor = { previewId: "preview", entryPath: "Review.md", resourceBaseUrl: null, document: null,
  metadata: { name: "Review.md", mimeType: "text/markdown", sizeBytes: 20 }, expiresAt: 9999999999 };
const clients: QueryClient[] = [];
const source: FilePreviewSource = { kind: "file", fileId: "notes" };
function setup(resource = source, checkoutKey?: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } }); clients.push(client);
  const preview = (key?: string) => <QueryClientProvider client={client}><FilePreview source={resource} instanceKey="session-one" connectionKey="alice" checkoutKey={key} /></QueryClientProvider>;
  const view = render(preview(checkoutKey));
  return { ...view, client, setCheckout: (key: string) => view.rerender(preview(key)) };
}
beforeEach(() => {
  vi.resetAllMocks();
  let count = 0;
  api.prepare.mockImplementation(() => Promise.resolve(({ ...descriptor, previewId: `preview-${++count}` })));
  api.content.mockResolvedValue(new TextEncoder().encode("# Product\n\n| Feature | Evidence |\n| --- | --- |\n| Browser | Real task |\n\n<script>unsafe()</script>"));
  api.close.mockResolvedValue({ closed: true });
  api.resourceUrl.mockImplementation((preview: FilePreviewDescriptor, path = preview.entryPath) => `talos-preview://${preview.previewId}/${path}`);
});
afterEach(() => { cleanup(); useAppStore.setState(useAppStore.getInitialState()); vi.restoreAllMocks(); vi.unstubAllGlobals(); clients.splice(0).forEach(client => client.clear()); });

it("renders through one prepared resource and releases its grant when the tab closes", async () => {
  api.content.mockResolvedValueOnce(new TextEncoder().encode("# Product\n\nSee `src/local.ts`.\n\n| Feature | Evidence |\n| --- | --- |\n| Browser | Real task |\n\n<script>unsafe()</script>"));
  const view = setup();
  expect(await screen.findByRole("heading", { name: "Product" })).toBeInTheDocument();
  expect(screen.getByRole("table")).toHaveTextContent("Real task");
  expect(screen.queryByRole("link", { name: "src/local.ts" })).toBeNull();
  expect(view.container.querySelector("script")).toBeNull();
  expect(api.prepare).toHaveBeenCalledWith({ source });
  expect(api.content).toHaveBeenCalledWith({ previewId: "preview-1", entryPath: "Review.md" });
  view.unmount();
  expect(api.close).toHaveBeenCalledWith({ previewId: "preview-1" });
});
it.each([["plan.md", 2], ["/outside/plan.md", 1]] as const)(
  "updates a preview after checkout changes according to its path %s",
  async (path, expectedPrepares) => {
    const view = setup({ kind: "sessionPath", sessionId: "session-1", path }, "main");
    await screen.findByRole("heading", { name: "Product" });
    expect(api.prepare).toHaveBeenCalledTimes(1);
    await act(async () => {
      view.setCheckout("feature");
      await Promise.resolve();
    });
    expect(api.prepare).toHaveBeenCalledTimes(expectedPrepares);
  },
);

it("uses the same resource contract for a session path", async () => {
  const session: FilePreviewSource = { kind: "sessionPath", sessionId: "session-1", path: "output/report.md" };
  setup(session);
  await screen.findByRole("heading", { name: "Product" });
  expect(screen.getByRole("textbox", { name: "File location" })).toHaveValue("output/report.md");
  expect(api.prepare).toHaveBeenCalledWith({ source: session });
});
it.each(["computer-b", undefined])("keeps nested files on the original Computer for source node %s", async nodeId => {
  useAppStore.getState().selectComputer("alice", nodeId ? "computer-a" : "computer-b");
  api.content.mockResolvedValue(new TextEncoder().encode("![Chart](talos-file://chart)\n\n[Report](talos-file://report)"));
  setup({ kind: "file", fileId: "notes", nodeId });
  useAppStore.getState().selectComputer("alice", "computer-c");
  fireEvent.click(await screen.findByRole("link", { name: "Report" }));
  expect(api.prepare).toHaveBeenCalledWith({ source: { kind: "file", fileId: "notes", nodeId: "computer-b" } });
  await waitFor(() => expect(api.prepare).toHaveBeenCalledWith({ source: { kind: "file", fileId: "chart", nodeId: "computer-b" } }));
  expect(useAppStore.getState().workspaceWindows).toContainEqual({ kind: "file", fileId: "report", nodeId: "computer-b" });
  fireEvent.click(screen.getByRole("button", { name: "Refresh webpage" }));
  await waitFor(() => expect(api.prepare).toHaveBeenCalledTimes(4));
  expect(api.prepare).toHaveBeenNthCalledWith(3, { source: { kind: "file", fileId: "notes", nodeId: "computer-b" } });
  expect(api.prepare).toHaveBeenLastCalledWith({ source: { kind: "file", fileId: "chart", nodeId: "computer-b" } });
});
it("uses the SDK URL for native HTML assets without eagerly copying their bytes", async () => {
  api.prepare.mockResolvedValue({ ...descriptor, metadata: { name: "report.html", mimeType: "text/html", sizeBytes: 12 * 1024 * 1024 } });
  setup();
  expect(await screen.findByTitle("report.html")).toHaveAttribute("src", "talos-preview://preview/Review.md");
  expect(screen.getByTitle("report.html")).toHaveAttribute("sandbox", "allow-scripts allow-forms");
  expect(api.content).not.toHaveBeenCalled();
});
it("does not reuse an old account's body after a failed new preparation", async () => {
  const view = setup(); await screen.findByRole("heading", { name: "Product" });
  api.prepare.mockRejectedValue(new TalosApiError({ code: "permissionDenied", message: "Access denied.", localization: null }));
  view.rerender(<QueryClientProvider client={view.client}><FilePreview source={source} instanceKey="session-one" connectionKey="bob" /></QueryClientProvider>);
  expect(screen.queryByRole("heading", { name: "Product" })).not.toBeInTheDocument();
  expect(await screen.findByRole("alert")).toHaveTextContent("Access denied.");
  expect(api.content).toHaveBeenCalledTimes(1);
  expect(api.close).toHaveBeenCalledWith({ previewId: "preview-1" });
});
it("retries through preparation after permission failure", async () => {
  api.prepare.mockRejectedValueOnce(new TalosApiError({ code: "permissionDenied", message: "Access denied.", localization: null }));
  setup(); await screen.findByRole("alert");
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  expect(await screen.findByRole("heading", { name: "Product" })).toBeInTheDocument();
});
it("refreshes only the owning context when two contexts preview the same file", async () => {
  api.prepare.mockImplementation(() => Promise.resolve(({ ...descriptor, previewId: crypto.randomUUID(), metadata: { name: "report.html", mimeType: "text/html", sizeBytes: 20 } })));
  const client = new QueryClient(); clients.push(client);
  render(<QueryClientProvider client={client}><div data-testid="one"><FilePreview source={source} connectionKey="actor" instanceKey="one" /></div><div data-testid="two"><FilePreview source={source} connectionKey="actor" instanceKey="two" /></div></QueryClientProvider>);
  const one = within(screen.getByTestId("one")); const two = within(screen.getByTestId("two"));
  const first = await one.findByTitle("report.html"); const second = await two.findByTitle("report.html");
  fireEvent.click(one.getByRole("button", { name: "Refresh webpage" }));
  await waitFor(() => expect(one.getByTitle("report.html")).not.toBe(first));
  expect(two.getByTitle("report.html")).toBe(second);
});

it("opens an outside document's relative link from the original file path", async () => {
  api.prepare.mockResolvedValue({ ...descriptor, entryPath: "report.md" });
  api.content.mockResolvedValue(new TextEncoder().encode("[Next](../notes/next.md#L3)"));
  setup({ kind: "sessionPath", sessionId: "owned", path: "/tmp/reports/report.md" });
  fireEvent.click(await screen.findByRole("link", { name: "Next" }));
  expect(api.openResource).toHaveBeenCalledWith({ kind: "sessionFile", sessionId: "owned", path: "/tmp/notes/next.md", position: { kind: "text", resourcePath: null, line: 3, encoding: "utf-8" } });
});

it("resolves Markdown resources and retains their images until an explicit refresh", async () => {
  let documents = 0; let images = 0;
  api.prepare.mockImplementation(({ source }: { source: FilePreviewSource }) => Promise.resolve(source.kind === "sessionPath"
    ? { ...descriptor, previewId: `preview-${++documents}`, entryPath: "docs/report.md" }
    : { ...descriptor, previewId: `picture-${++images}`, entryPath: "attached.png", metadata: { name: "attached.png", mimeType: "image/png", sizeBytes: 4 } }));
  api.content.mockResolvedValue(new TextEncoder().encode("[Next](next.md)\n\n[Sibling](sibling.rs:14)\n\nInspect `../src/main.rs:9`.\n\n[Source](/workspace/project/src/lib.rs#L27)\n\n![Chart](images/100%25%20done.png)\n\n![Attached](talos-file://image-1)"));
  const view = setup({ kind: "sessionPath", sessionId: "session-1", path: "docs/report.md" });
  fireEvent.click(await screen.findByRole("link", { name: "Next" }));
  expect(api.openResource).toHaveBeenCalledWith({ kind: "sessionFile", sessionId: "session-1", path: "docs/next.md" });
  fireEvent.click(screen.getByRole("link", { name: "Sibling" }));
  expect(api.openResource).toHaveBeenLastCalledWith({ kind: "sessionFile", sessionId: "session-1", path: "docs/sibling.rs", position: { kind: "text", resourcePath: null, line: 14, encoding: "utf-8" } });
  fireEvent.click(screen.getByRole("link", { name: "../src/main.rs:9" }));
  expect(api.openResource).toHaveBeenLastCalledWith({ kind: "sessionFile", sessionId: "session-1", path: "src/main.rs", position: { kind: "text", resourcePath: null, line: 9, encoding: "utf-8" } });
  fireEvent.click(screen.getByRole("link", { name: "Source" }));
  expect(api.openResource).toHaveBeenLastCalledWith({ kind: "sessionFile", sessionId: "session-1", path: "/workspace/project/src/lib.rs", position: { kind: "text", resourcePath: null, line: 27, encoding: "utf-8" } });
  const chart = screen.getByAltText("Chart"); const attached = await screen.findByAltText("Attached");
  expect(chart).toHaveAttribute("src", "talos-preview://preview-1/docs/images/100% done.png");
  expect(attached).toHaveAttribute("src", "talos-preview://picture-1/attached.png");
  expect(api.prepare).toHaveBeenCalledWith({ source: { kind: "file", fileId: "image-1" } });
  view.rerender(<QueryClientProvider client={view.client}><FilePreview source={{ kind: "sessionPath", sessionId: "session-1", path: "docs/report.md" }} instanceKey="session-one" connectionKey="alice" position={{ kind: "markdown", resourcePath: "docs/report.md", scrollTop: 120 }} /></QueryClientProvider>);
  expect(screen.getByAltText("Chart")).toBe(chart);
  expect(screen.getByAltText("Attached")).toBe(attached);
  expect(api.prepare).toHaveBeenCalledTimes(2);
  expect(api.close).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Refresh webpage" }));
  await waitFor(() => expect(screen.getByAltText("Attached")).toHaveAttribute("src", "talos-preview://picture-2/attached.png"));
  expect(screen.getByAltText("Chart")).toHaveAttribute("src", "talos-preview://preview-2/docs/images/100% done.png");
  expect(screen.getByAltText("Chart")).not.toBe(chart);
  expect(screen.getByAltText("Attached")).not.toBe(attached);
  expect(api.prepare).toHaveBeenCalledTimes(4);
  expect(api.close).toHaveBeenCalledWith({ previewId: "preview-1" });
  expect(api.close).toHaveBeenCalledWith({ previewId: "picture-1" });
});

it("shows package metadata and downloads the original archive", async () => {
  const metadata = { name: "source-bundle.tar", mimeType: "application/x-tar", sizeBytes: 10240 };
  const bytes = new Uint8Array([1, 2, 3]);
  api.prepare.mockResolvedValue({ ...descriptor, entryPath: metadata.name, metadata, document: null });
  api.content.mockResolvedValue(bytes);
  setup();
  expect(await screen.findByRole("heading", { name: metadata.name })).toBeInTheDocument();
  expect(screen.getByRole("status")).toHaveTextContent("Download");
  expect(screen.getByText("application/x-tar · 10.0 KiB")).toBeInTheDocument();
  expect(api.content).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Download file" }));
  await waitFor(() => expect(api.content).toHaveBeenCalledWith(expect.objectContaining({ entryPath: metadata.name }), metadata.name));
  expect(api.download).toHaveBeenCalledWith(bytes, metadata.name, metadata.mimeType);
});

it("downloads the original Office source while displaying its derived PDF", async () => {
  const metadata = { name: "report.docx", mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", sizeBytes: 2048 };
  const bytes = new Uint8Array([4, 5, 6]);
  api.prepare.mockResolvedValue({ ...descriptor, entryPath: metadata.name, metadata, document: { kind: "pdf", resourcePath: "__preview__/document.pdf" } });
  api.content.mockResolvedValue(bytes);
  setup();
  await screen.findByText("Converted document");
  fireEvent.click(screen.getByRole("button", { name: "Download file" }));
  await waitFor(() => expect(api.download).toHaveBeenCalledWith(bytes, metadata.name, metadata.mimeType));
  expect(api.content).toHaveBeenCalledWith(expect.objectContaining({ entryPath: metadata.name }), metadata.name);
});

it("switches HTML between browser and shared source view within one resource grant", async () => {
  const createRange = document.createRange.bind(document);
  vi.spyOn(document, "createRange").mockImplementation(() => Object.assign(createRange(), { getClientRects: () => [], getBoundingClientRect: () => new DOMRect() }));
  const body = new TextEncoder().encode("<h1>HTML source</h1>");
  api.prepare.mockResolvedValue({ ...descriptor, entryPath: "report.html", metadata: { name: "report.html", mimeType: "text/html", sizeBytes: body.byteLength } });
  api.readBytes.mockResolvedValue({ offset: 0, metadata: { sizeBytes: body.byteLength }, data: body });
  const client = new QueryClient(); clients.push(client);
  function Controlled() {
    const [position, setPosition] = useState<FilePreviewPosition>();
    return <FilePreview source={source} connectionKey="alice" instanceKey="html" position={position} onPositionChange={setPosition} />;
  }
  const view = render(<QueryClientProvider client={client}><Controlled /></QueryClientProvider>);
  await screen.findByTitle("report.html");
  fireEvent.click(screen.getByRole("button", { name: "Source" }));
  await waitFor(() => expect(view.container.querySelector(".cm-content")).toHaveTextContent("<h1>HTML source</h1>"));
  fireEvent.click(screen.getByRole("button", { name: "Preview" }));
  expect(await screen.findByTitle("report.html")).toBeInTheDocument();
  expect(api.prepare).toHaveBeenCalledTimes(1);
  expect(api.readBytes).toHaveBeenCalledWith({ previewId: "preview", resourcePath: "report.html", offset: 0, limit: 1024 * 1024 });
});

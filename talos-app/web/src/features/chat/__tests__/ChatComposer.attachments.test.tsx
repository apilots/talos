// @vitest-environment jsdom

import "@testing-library/jest-dom/vitest";

import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileInfo, FileUploadOptions } from "@talos/sdk-browser";

import "@/shared/i18n/setup";
import { ComposerAttachments } from "../components/ComposerAttachments";
import {
  ControlledComposer,
  getComposerInput,
  renderComposer,
  renderControlledComposer,
  renderWithQueryClient,
} from "./ChatComposer.test-utils";

const fileApiMocks = vi.hoisted(() => ({
  upload: vi.fn(),
  list: vi.fn(),
}));

vi.mock("../api", () => ({
  createFsDirectory: vi.fn(),
  readFsDirectory: vi.fn(),
  suggestSkills: vi.fn().mockResolvedValue([]),
}));

vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({ files: fileApiMocks }),
}));

describe("ChatComposer attachments", () => {
  beforeEach(() => {
    fileApiMocks.upload.mockResolvedValue({
      file: fileInfo("file-image", "pasted.png", "image/png", 3),
    });
    fileApiMocks.list.mockResolvedValue({
      data: [fileInfo("file-existing", "existing.pdf", "application/pdf", 10)],
      nextCursor: null,
    });
  });

  afterEach(() => {
    cleanup();
    fileApiMocks.upload.mockReset();
    fileApiMocks.list.mockReset();
    vi.restoreAllMocks();
  });

  it("explains missing capabilities and opens the picker synchronously once images are supported", () => {
    const menu = (supportedKinds?: ("image" | "file")[]) => (
      <ComposerAttachments availableFiles={[]} disabled={false} hasMoreAvailable={false}
        isLoading={false} isLoadingMore={false} supportedKinds={supportedKinds} onAutomationMode={vi.fn()}
        onLoadAvailable={vi.fn()} onLoadMoreAvailable={vi.fn()} onSelect={vi.fn()} onUpload={vi.fn()} />
    );
    const view = renderWithQueryClient(menu());
    const input = view.container.querySelector<HTMLInputElement>('input[type="file"]')!;
    const open = vi.spyOn(input, "click");
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    const upload = screen.getByRole("button", { name: "Upload a file" });
    expect(upload).toBeDisabled();
    expect(upload).toHaveAccessibleDescription(/Attachment support is not yet known/);
    fireEvent.click(upload);
    expect(open).not.toHaveBeenCalled();

    view.rerender(menu(["image"]));
    expect(upload).toBeEnabled();
    expect(upload).toHaveAccessibleDescription("Only images can be attached.");
    expect(input).toHaveAttribute("accept", "image/*");
    fireEvent.click(upload);
    expect(open).toHaveBeenCalledOnce();

    view.rerender(menu(["image", "file"]));
    expect(upload).not.toHaveAccessibleDescription();
    expect(input).not.toHaveAttribute("accept");
  });

  it("keeps pasted text and lets the user retry files when model capabilities arrive", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn();
    const view = renderWithQueryClient(<ControlledComposer onSend={onSend} />);
    const image = new File(["png"], "pasted.png", { type: "image/png" });
    getComposerInput().focus();
    await user.paste({ files: [image], getData: () => "Review" } as unknown as DataTransfer);
    expect(getComposerInput()).toHaveValue("Review");
    expect(screen.getByText(/Attachment support is not yet known/)).toBeVisible();
    expect(screen.queryByText("pasted.png")).not.toBeInTheDocument();
    expect(fileApiMocks.upload).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSend).toHaveBeenCalledWith([], undefined);
    expect(screen.queryByText(/Attachment support is not yet known/)).not.toBeInTheDocument();
    fireEvent.paste(getComposerInput(), { clipboardData: { files: [image] } });
    expect(screen.getByText(/Attachment support is not yet known/)).toBeVisible();
    view.rerender(<ControlledComposer supportedAttachmentKinds={["image"]} onSend={onSend} />);
    expect(screen.queryByText(/Attachment support is not yet known/)).not.toBeInTheDocument();
    fireEvent.paste(getComposerInput(), { clipboardData: { files: [image] } });
    await screen.findByText("pasted.png");
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSend).toHaveBeenCalledWith([expect.objectContaining({ fileId: "file-image" })], undefined);
  });

  it("keeps the paste notice after a failed send or another paste during submission", async () => {
    let accept!: () => void;
    const onSend = vi.fn().mockRejectedValueOnce(new Error("Offline"))
      .mockImplementationOnce(() => new Promise<void>(resolve => { accept = resolve; }));
    renderControlledComposer({ initialDraft: "First", onSend });
    const paste = () => fireEvent.paste(getComposerInput(), { clipboardData: { files: [new File(["x"], "x.txt")] } });
    paste();
    await userEvent.setup().click(screen.getByRole("button", { name: "Send" }));
    expect(onSend).toHaveBeenCalledOnce();
    expect(screen.getByText(/Attachment support is not yet known/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    paste();
    await act(async () => { accept(); await Promise.resolve(); });
    expect(screen.getByText(/Attachment support is not yet known/)).toBeVisible();
  });

  it("uploads a pasted image and sends an attachment-only input", async () => {
    const onSend = vi.fn<(files: Pick<FileInfo, "fileId">[]) => Promise<void>>().mockResolvedValue(undefined);
    renderControlledComposer({
      onSend,
      supportedAttachmentKinds: ["image"],
    });
    const image = new File(["png"], "pasted.png", { type: "image/png" });

    fireEvent.paste(getComposerInput(), { clipboardData: { files: [image] } });

    expect(await screen.findByText("pasted.png")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend.mock.calls[0]?.[0].map((file: Pick<FileInfo, "fileId">) => file.fileId)).toEqual(["file-image"]);
    await waitFor(() => expect(screen.queryByText("pasted.png")).not.toBeInTheDocument());
  });

  it("pastes a document and image without losing the native text selection replacement", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn<(files: Pick<FileInfo, "fileId">[]) => void>();
    renderControlledComposer({ initialDraft: "Review this", supportedAttachmentKinds: ["image", "file"], onSend });
    const editor = getComposerInput();
    editor.focus();
    editor.setSelectionRange(7, 11);
    const notes = new File(["notes"], "notes.txt", { type: "text/plain" });
    const image = new File(["png"], "chart.png", { type: "image/png" });
    fileApiMocks.upload.mockImplementation((_request, file: File) =>
      Promise.resolve({ file: fileInfo(file.name, file.name, file.type, file.size) }));

    await user.paste({ files: [notes, image], getData: () => "these" } as unknown as DataTransfer);

    expect(editor).toHaveValue("Review these");
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSend.mock.calls[0]?.[0].map(file => file.fileId)).toEqual(["notes.txt", "chart.png"]);
  });

  it("retains a file pasted for the next message while the previous submission is pending", async () => {
    let accept!: () => void;
    const onSend = vi.fn().mockImplementationOnce(() => new Promise<void>(resolve => { accept = resolve; }));
    renderControlledComposer({ initialDraft: "First", supportedAttachmentKinds: ["file"], onSend });
    fileApiMocks.upload.mockResolvedValue({ file: fileInfo("doc", "notes.pdf", "application/pdf", 4) });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    const file = new File(["data"], "notes.pdf", { type: "application/pdf" });
    fireEvent.paste(getComposerInput(), { clipboardData: { files: [file] } });
    await screen.findByRole("button", { name: "Remove notes.pdf" });
    await act(async () => { accept(); await Promise.resolve(); });
    expect(screen.getByText("notes.pdf")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(onSend.mock.calls[1][0]).toMatchObject([{ fileId: "doc" }]);
  });

  it("blocks partial sends after a failed upload until the failed item is removed", async () => {
    const onSend = vi.fn();
    fileApiMocks.upload.mockRejectedValueOnce(new Error("Upload interrupted"));
    renderComposer({ onSend, supportedAttachmentKinds: ["image", "file"] });
    const notes = new File(["notes"], "notes.txt", { type: "text/plain" });
    const image = new File(["png"], "pasted.png", { type: "image/png" });
    fireEvent.paste(getComposerInput(), { clipboardData: { files: [notes, image] } });
    expect(await screen.findByText(/Upload interrupted/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.keyDown(getComposerInput(), { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Remove notes.txt" }));
    expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
  });

  it("uploads multiple files with independent progress and preserves selection order", async () => {
    const uploads = new Map<
      string,
      {
        options: FileUploadOptions;
        resolve: (response: { file: FileInfo }) => void;
      }
    >();
    fileApiMocks.upload.mockImplementation(
      (_request, data: File, options: FileUploadOptions) =>
        new Promise<{ file: FileInfo }>((resolve) => {
          uploads.set(data.name, { options, resolve });
        }),
    );
    const onSend = vi.fn<(files: Pick<FileInfo, "fileId">[]) => Promise<void>>().mockResolvedValue(undefined);
    const { container } = renderControlledComposer({
      onSend,
      supportedAttachmentKinds: ["image", "file"],
    });
    const docx = new File(["docx"], "notes.docx", {
      type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    });
    const image = new File(["png"], "chart.png", { type: "image/png" });

    const csv = new File(["a,b"], "data.csv", { type: "text/csv" });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(screen.getByRole("button", { name: "Upload a file" }));
    const input = container.querySelector<HTMLInputElement>('input[type="file"]');
    expect(input).toHaveAttribute("multiple");
    fireEvent.change(input!, { target: { files: [docx, image, csv] } });

    expect(await screen.findByText("notes.docx")).toBeInTheDocument();
    expect(screen.getByText("data.csv")).toBeInTheDocument();
    expect(screen.getByText("chart.png")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();

    act(() => {
      uploads.get("notes.docx")?.options.onProgress?.({
        loadedBytes: 4,
        totalBytes: 8,
      });
    });
    expect(screen.getByRole("progressbar", { name: "Uploading notes.docx" })).toHaveAttribute(
      "aria-valuenow",
      "50",
    );

    await act(() => {
      uploads.get("data.csv")?.resolve({ file: fileInfo("file-csv", "data.csv", csv.type, 3) });
      uploads.get("chart.png")?.resolve({
        file: fileInfo("file-image", "chart.png", "image/png", 3),
      });
      uploads.get("notes.docx")?.resolve({
        file: fileInfo("file-docx", "notes.docx", docx.type, 4),
      });
     return Promise.resolve(); });

    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend.mock.calls[0]?.[0].map((file: Pick<FileInfo, "fileId">) => file.fileId)).toEqual([
      "file-docx",
      "file-image",
      "file-csv",
    ]);
  });

  it("selects an existing compatible file without uploading it again", async () => {
    const onSend = vi.fn<(files: Pick<FileInfo, "fileId">[]) => Promise<void>>().mockResolvedValue(undefined);
    renderControlledComposer({
      initialDraft: "Summarize this",
      onSend,
      supportedAttachmentKinds: ["file"],
    });

    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(screen.getByRole("button", { name: "Choose an existing file" }));
    fireEvent.click(await screen.findByRole("button", { name: /existing\.pdf/i }));
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(fileApiMocks.upload).not.toHaveBeenCalled();
    expect(onSend.mock.calls[0]?.[0][0]?.fileId).toBe("file-existing");
  });

  it("disables attachment controls when the model has no attachment input", () => {
    renderComposer();

    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
  });
});

function fileInfo(
  fileId: string,
  originalFilename: string,
  mimeType: string,
  sizeBytes: number,
): FileInfo {
  return {
    fileId,
    scope: { type: "personal" },
    originalFilename,
    mimeType,
    sizeBytes,
    tags: [],
    metadata: {},
    createdAt: 1,
    updatedAt: 1,
  };
}

import { expect, it, vi } from "vitest";
import { createFilePreviewClient, decodePreviewPath, resolvePreviewResourcePath } from "../file-preview";
import { bindPreviewReader, scopedPreviewReader } from "../computer-routes/preview";
import { TalosClient } from "../client";
import { AppServerClient } from "../app-server";
import type { FilePreviewDescriptor } from "../types";
const descriptor: FilePreviewDescriptor = { previewId: "p", entryPath: "folder/report.html", resourceBaseUrl: null, document: null,
  metadata: { name: "report.html", mimeType: "text/html", sizeBytes: 1024 * 1024 + 3 }, expiresAt: 123 };
it("assembles bounded chunks once for every transport", async () => {
  const source = new Uint8Array(descriptor.metadata.sizeBytes).fill(65);
  const read = vi.fn(({ offset, limit }: import("../types").FilePreviewReadRequest) => Promise.resolve(({ metadata: descriptor.metadata, offset,
    dataBase64: Buffer.from(source.subarray(offset, offset + limit)).toString("base64") })));
  const preview = createFilePreviewClient({ prepare: vi.fn(), read, close: vi.fn() }, (p, path) => `native://${p.previewId}/${path}`);
  const content = await preview.content(descriptor);
  expect(Buffer.compare(content, source)).toBe(0);
  expect(read.mock.calls.map(([part]) => part)).toEqual([
    { previewId: "p", resourcePath: descriptor.entryPath, offset: 0, limit: 0 },
    { previewId: "p", resourcePath: descriptor.entryPath, offset: 0, limit: 1024 * 1024 },
    { previewId: "p", resourcePath: descriptor.entryPath, offset: 1024 * 1024, limit: 3 },
  ]);
});
it("adapts identical DTOs to HTTP and app-server without reconstructing source semantics", async () => {
  const request = vi.fn().mockResolvedValue(descriptor);
  const http = new TalosClient({ request }, { stream: vi.fn() }, "https://talos.example");
  const rpc = new AppServerClient({ request, onEvent: vi.fn() });
  const params = { source: { kind: "sessionPath" as const, sessionId: "s", path: "output/report.html" } };
  await http.files.preview.prepare(params); await rpc.files.preview.prepare(params);
  expect(request).toHaveBeenNthCalledWith(1, "https://talos.example/v1/file-previews", { method: "POST", body: JSON.stringify(params) });
  expect(request).toHaveBeenNthCalledWith(2, "file/preview/prepare", params);
  const range = { previewId: "p", resourcePath: descriptor.entryPath, offset: 7, limit: 3 };
  request.mockResolvedValueOnce({ metadata: descriptor.metadata, offset: 7, dataBase64: "QUJD" });
  expect(await rpc.files.preview.readResource(range)).toEqual(new Uint8Array([65, 66, 67]));
  expect(request).toHaveBeenLastCalledWith("file/preview/read", range);
  expect(http.files.preview.resourceUrl({ ...descriptor, resourceBaseUrl: "https://p.preview.example/" }, "assets/a b.png")).toBe("https://p.preview.example/assets/a%20b.png");
});

it("reads current size for changed session files and rejects changes during assembly", async () => {
  const read = vi.fn<(request: import("../types").FilePreviewReadRequest) => Promise<import("../types").FilePreviewContent>>().mockResolvedValueOnce({ metadata: { ...descriptor.metadata, sizeBytes: 6 }, offset: 0, dataBase64: "" })
    .mockResolvedValueOnce({ metadata: { ...descriptor.metadata, sizeBytes: 7 }, offset: 0, dataBase64: Buffer.from("report").toString("base64") });
  const preview = createFilePreviewClient({ prepare: vi.fn(), read, close: vi.fn() }, () => "");
  await expect(preview.content(descriptor)).rejects.toThrow("Preview content changed");
  expect(read.mock.calls[1][0].limit).toBe(6);
});

it("resolves Markdown and HTML references from their document directory with standard URL rules", () => {
  expect(resolvePreviewResourcePath("docs/report.md", "images/chart.png")).toBe("docs/images/chart.png");
  expect(resolvePreviewResourcePath("docs/report.md", "../next.md")).toBe("next.md");
  expect(resolvePreviewResourcePath("docs/report.md", "/assets/a%20b.png")).toBe("assets/a b.png");
  expect(resolvePreviewResourcePath("docs/report.md", "plots/100%.png")).toBe("docs/plots/100%.png");
  expect(resolvePreviewResourcePath("docs/report.md", "plots/100%25%20done.png")).toBe("docs/plots/100% done.png");
  expect(resolvePreviewResourcePath("docs/report.md", "plots/100% done.png")).toBe("docs/plots/100% done.png");
  expect(resolvePreviewResourcePath("docs/report.md", "https://example.com/report")).toBeUndefined();
  expect(resolvePreviewResourcePath("docs/report.md", "report.md:12")).toBeUndefined();
});

it("normalizes source citations against their document directory", async () => {
  const { isLocalFileReference, isRootFileLineCitation, parseFilePreviewReference } = await import("../file-preview");
  expect(parseFilePreviewReference("src/worker.rs:27:5")).toEqual({ path: "src/worker.rs", line: 27 });
  expect(parseFilePreviewReference("report.md:12")).toEqual({ path: "report.md", line: 12 });
  expect(parseFilePreviewReference("lib.rs:27:5", { fromPath: "docs/report.md" })).toEqual({ path: "docs/lib.rs", line: 27 });
  expect(parseFilePreviewReference("file:///tmp/report%20one.rs#L12")).toEqual({ path: "/tmp/report one.rs", line: 12 });
  expect(parseFilePreviewReference("a%23b.rs:12", { fromPath: "docs/report.md" })).toEqual({ path: "docs/a#b.rs", line: 12 });
  expect(parseFilePreviewReference("/workspace/project/src/lib.rs#L27", { fromPath: "docs/report.md" })).toEqual({ path: "/workspace/project/src/lib.rs", line: 27 });
  expect(parseFilePreviewReference("../src/lib.rs#L27", { fromPath: "docs/report.md" })).toEqual({ path: "src/lib.rs", line: 27 });
  expect(parseFilePreviewReference("../other.md", { fromPath: "/tmp/docs/report.md" })).toEqual({ path: "/tmp/other.md" });
  expect(parseFilePreviewReference("other.md", { fromPath: "../reports/report.md" })).toEqual({ path: "../reports/other.md" });
  expect(parseFilePreviewReference("../a%23b.md", { fromPath: "report.md" })).toEqual({ path: "../a#b.md" });
  expect(parseFilePreviewReference("reports/100% done.md")).toEqual({ path: "reports/100% done.md" });
  expect(parseFilePreviewReference("file:///workspace/reports/100%25%20done.md#L12")).toEqual({ path: "/workspace/reports/100% done.md", line: 12 });
  expect(isRootFileLineCitation("report.md:12")).toBe(true);
  expect(isRootFileLineCitation("lib.rs:27:5")).toBe(true);
  expect(isRootFileLineCitation("tel:12345")).toBe(false);
  expect(isRootFileLineCitation("127.0.0.1:8080")).toBe(false);
  expect(isRootFileLineCitation("https://example.com:8080")).toBe(false);
  expect(isLocalFileReference("report.md:12")).toBe(true);
  expect(isLocalFileReference("file:///tmp/a.md")).toBe(true);
  expect(isLocalFileReference("mailto:support@example.test")).toBe(false);
  expect(isLocalFileReference("tel:12345")).toBe(false);
  expect(isLocalFileReference("https://example.test:8080/page")).toBe(false);
  expect(isLocalFileReference("#section")).toBe(false);
  expect(isLocalFileReference("//example.test/page")).toBe(false);
});

it("decodes valid preview resource paths and rejects empty, malformed or traversal segments", async () => {
  expect(decodePreviewPath("folder/a%20b/100%25.png")).toBe("folder/a b/100%.png");
  for (const invalid of ["", "/a", "a/", "a//b", ".", "..", "a/%2e%2e/b", "a%2fb", "a%5cb", "a%00b", "100%"]) {
    expect(decodePreviewPath(invalid)).toBeUndefined();
  }
  const request = vi.fn();
  const grant = { ...descriptor, expiresAt: Math.floor(Date.now() / 1000) + 60 };
  bindPreviewReader(grant, "/resources", { request });
  const read = scopedPreviewReader(grant)!;
  const options = { method: "GET" as const, signal: new AbortController().signal };
  await read({ ...options, path: "assets/100% done.png" });
  expect(request).toHaveBeenCalledWith("/resources/p/assets/100%25%20done.png", expect.anything());
  for (const path of ["../private", "a/%2e%2e/b", "a%2fb", "a%5cb", "a\0b"]) {
    await expect(read({ ...options, path })).rejects.toThrow("Invalid preview request");
  }
  expect(request).toHaveBeenCalledTimes(1);
});

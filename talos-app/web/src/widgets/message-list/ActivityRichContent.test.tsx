// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { ExternalContentReference, ManagedContentFile } from "./ActivityRichContent";

vi.mock("./FileImage", () => ({ FileImage: ({ label }: { label: string }) => <span aria-label={label} role="img" /> }));
afterEach(cleanup);

it("recognizes managed image MIME essence while retaining File preview links for other media", () => {
  render(<><ManagedContentFile fileId="image" mimeType="IMAGE/PNG; charset=binary" label="Agent image" />
    <ManagedContentFile fileId="audio" mimeType="audio/wav" label="Agent audio" /></>);

  expect(screen.getByRole("img", { name: "Agent image" })).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Agent audio" })).toHaveAttribute("href", "talos-file://audio");
});

it("preserves opaque resource references as text without granting navigation or fetch authority", () => {
  render(<ExternalContentReference uri="urn:external:resource" title="External resource" mimeType="text/plain" />);

  expect(screen.getByText("External resource")).toBeInTheDocument();
  expect(screen.getByText("urn:external:resource")).toBeInTheDocument();
  expect(screen.queryByRole("link")).not.toBeInTheDocument();
});

it("shows canonical attachment and reference blocks without expanding the process rail", async () => {
  const { MessageList } = await import("./MessageList");
  render(<MessageList emptyTitle="" emptyDetail="" blocks={[{ id: "canonical", kind: "timeline", live: false, items: [
    { itemId: "file", kind: "rich_content", phase: "commentary", status: "completed", startedAtMs: 1,
      content: { type: "attachment", data: { role: "assistant", fileId: "canonical-image", mimeType: "image/png", label: "Canonical image" } } },
    { itemId: "ref", kind: "rich_content", phase: "commentary", status: "completed", startedAtMs: 1,
      content: { type: "resourceReference", data: { role: "reasoning", uri: "urn:canonical", title: "Canonical reference", mimeType: null } } },
  ] }]} />);
  expect(screen.getByRole("img", { name: "Canonical image" })).toBeVisible();
  expect(screen.getByText("Canonical reference")).toBeVisible();
  expect(screen.getByText("Thinking")).toBeVisible();
});

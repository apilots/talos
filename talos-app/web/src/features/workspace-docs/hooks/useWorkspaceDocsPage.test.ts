// @vitest-environment jsdom

import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { useWorkspaceDocsPage } from "./useWorkspaceDocsPage";

const getWorkspaceDoc = vi.fn();
const putWorkspaceDoc = vi.fn();

vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    workspaceDocs: {
      get: getWorkspaceDoc,
      put: putWorkspaceDoc,
    },
  }),
}));

vi.mock("@/features/chat", () => ({
  useConnectionKey: () => "test-connection",
}));

describe("useWorkspaceDocsPage", () => {
  beforeEach(() => {
    vi.clearAllMocks();

    getWorkspaceDoc.mockImplementation((kind: string) => Promise.resolve(({
      doc: {
        kind,
        path: `${kind.toUpperCase()}.md`,
        exists: true,
        content: `# ${kind}`,
        updated_at: 1776393847462,
        version_token: `${kind}-token`,
      },
    })));

    putWorkspaceDoc.mockImplementation((kind: string, request: { content: string }) => Promise.resolve(({
      doc: {
        kind,
        path: `${kind.toUpperCase()}.md`,
        exists: true,
        content: request.content,
        updated_at: 1776393847462,
        version_token: `${kind}-next-token`,
      },
    })));
  });

  it("loads the selected workspace document", async () => {
    const { result } = renderHook(() => useWorkspaceDocsPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.selectedDetail.kind).toBe("memory");
      expect(result.current.docDraft).toBe("# memory");
    });
  });

  it("preserves rejected workspace drafts and surfaces the validation error", async () => {
    putWorkspaceDoc.mockRejectedValueOnce(new Error("User Workspace Memory generated metadata is required"));
    const { result } = renderHook(() => useWorkspaceDocsPage(), { wrapper: createQueryWrapper() });
    await waitFor(() => expect(result.current.docDraft).toBe("# memory"));
    act(() => result.current.setDocDraft("unfinished"));
    act(() => result.current.saveCurrent());
    await waitFor(() => expect(result.current.saveError).toBe("User Workspace Memory generated metadata is required"));
    expect(result.current.docDraft).toBe("unfinished");
  });

  it("saves the current workspace document with version matching", async () => {
    const { result } = renderHook(() => useWorkspaceDocsPage(), {
      wrapper: createQueryWrapper(),
    });

    await waitFor(() => {
      expect(result.current.selectedDetail.version_token).toBe("memory-token");
    });

    act(() => {
      result.current.setDocDraft("# updated");
    });

    act(() => result.current.saveCurrent());
    await waitFor(() => expect(putWorkspaceDoc).toHaveBeenCalledWith("memory", {
      content: "# updated",
      base_version: {
        mode: "match",
        version_token: "memory-token",
      },
    }));
  });
});

import { afterEach, describe, expect, it, vi } from "vitest";

import { bindComputerTarget, deferProductClient } from "./computer-target";

import {
  getTalosClient,
  resetTalosClientFactory,
  setTalosClientFactory,
  type TalosWebClient,
} from "./client";

describe("Talos client runtime factory", () => {
  afterEach(() => {
    resetTalosClientFactory();
  });

  it("allows desktop runtime to inject a transport-specific client", () => {
    const client = { marker: "desktop" } as unknown as TalosWebClient;
    const factory = vi.fn(() => client);

    setTalosClientFactory(factory);

    expect(getTalosClient()).toBe(client);
    expect(factory).toHaveBeenCalledTimes(1);
  });
});


it("binds capabilities only when used and keeps File and preview identities stable", async () => {
  const prepare = vi.fn().mockResolvedValue({});
  const readFiles = vi.fn();
  const readPreview = vi.fn();
  const listModels = vi.fn().mockResolvedValue({ models: [] });
  const client = {
    models: { list: listModels },
    get files() {
      readFiles();
      return { get preview() { readPreview(); return { prepare }; } };
    },
  } as unknown as TalosWebClient;
  const resolve = vi.fn().mockResolvedValue(client);
  const bound = bindComputerTarget(client, "computer-b", resolve);
  expect(readFiles).not.toHaveBeenCalled();
  await bound.models.list();
  expect(listModels).toHaveBeenCalledWith({ nodeId: "computer-b" });
  expect(readFiles).not.toHaveBeenCalled();
  const files = bound.files;
  expect(bound.files).toBe(files);
  expect(readPreview).not.toHaveBeenCalled();
  const preview = files.preview;
  expect(files.preview).toBe(preview);
  expect(readPreview).toHaveBeenCalledTimes(1);
  await preview.prepare({ source: { kind: "file", fileId: "document" } });
  expect(prepare).toHaveBeenLastCalledWith({ source: { kind: "file", fileId: "document", nodeId: "computer-b" } });
  await preview.prepare({ source: { kind: "file", fileId: "document", nodeId: "computer-c" } });
  expect(resolve).toHaveBeenLastCalledWith("computer-c");
  expect(prepare).toHaveBeenLastCalledWith({ source: { kind: "file", fileId: "document", nodeId: "computer-c" } });
  resolve.mockClear();
  const source = { kind: "sessionPath", sessionId: "saved-session", path: "report.docx" } as const;
  await preview.prepare({ source });
  expect(prepare).toHaveBeenLastCalledWith({ source });
  expect(resolve).not.toHaveBeenCalled();
});

it("does not inspect unused local capabilities when binding a deferred product client", async () => {
  const readFiles = vi.fn(() => { throw new Error("Files have not been requested."); });
  const local = { models: { list: vi.fn() }, get files() { return readFiles(); } } as unknown as TalosWebClient;
  const listModels = vi.fn().mockResolvedValue({ models: [] });
  const resolve = vi.fn().mockResolvedValue({ models: { list: listModels } });
  const deferred = deferProductClient(local, resolve);
  const bound = bindComputerTarget(deferred, "computer-b");
  expect(readFiles).not.toHaveBeenCalled();
  expect(resolve).not.toHaveBeenCalled();
  await bound.models.list();
  expect(listModels).toHaveBeenCalledWith({ nodeId: "computer-b" });
  expect(resolve).toHaveBeenCalledTimes(1);
  expect(readFiles).not.toHaveBeenCalled();
});

it("binds Profile reads to the selected Computer and resolves explicit targets", async () => {
  const selectedRead = vi.fn().mockResolvedValue({ sessionCount: 1 });
  const otherRead = vi.fn().mockResolvedValue({ sessionCount: 2 });
  const selected = { profile: { read: selectedRead } } as unknown as TalosWebClient;
  const other = { profile: { read: otherRead } } as unknown as TalosWebClient;
  const resolve = vi.fn((nodeId: string) => Promise.resolve(nodeId === "computer-c" ? other : selected));
  const bound = bindComputerTarget(selected, "computer-b", resolve);

  await expect(bound.profile.read()).resolves.toEqual({ sessionCount: 1 });
  await expect(bound.profile.read({ nodeId: "computer-c" })).resolves.toEqual({ sessionCount: 2 });

  await bound.profile.read({ nodeId: undefined });
  expect(resolve.mock.calls).toEqual([["computer-b"], ["computer-c"], ["computer-b"]]);
  expect(selectedRead).toHaveBeenLastCalledWith({ nodeId: "computer-b" });
  expect(selectedRead).toHaveBeenCalledWith({ nodeId: "computer-b" });
  expect(otherRead).toHaveBeenCalledWith({ nodeId: "computer-c" });
});

it("defers agents and agentProviders calls to the resolved product client", async () => {
  const localAgentsList = vi.fn();
  const localProvidersList = vi.fn();
  const remoteAgentsList = vi.fn().mockResolvedValue({ data: [], nextCursor: null });
  const remoteAgentsRead = vi.fn().mockResolvedValue({});
  const remoteProvidersList = vi.fn().mockResolvedValue({ data: [] });
  const local = {
    agents: { list: localAgentsList, read: vi.fn(), create: vi.fn(), update: vi.fn(), delete: vi.fn() },
    agentProviders: { list: localProvidersList },
  } as unknown as TalosWebClient;
  const remote = {
    agents: { list: remoteAgentsList, read: remoteAgentsRead, create: vi.fn(), update: vi.fn(), delete: vi.fn() },
    agentProviders: { list: remoteProvidersList },
  } as unknown as TalosWebClient;
  const resolve = vi.fn().mockResolvedValue(remote);
  const deferred = deferProductClient(local, resolve);

  await deferred.agents.list({ nodeId: "computer-b" });
  await deferred.agents.read({ agentRef: { nodeId: "computer-b", agentId: "reviewer" } });
  await deferred.agentProviders.list({ nodeId: "computer-b" });

  expect(resolve).toHaveBeenCalledTimes(3);
  expect(localAgentsList).not.toHaveBeenCalled();
  expect(localProvidersList).not.toHaveBeenCalled();
  expect(remoteAgentsList).toHaveBeenCalledWith({ nodeId: "computer-b" });
  expect(remoteAgentsRead).toHaveBeenCalledWith({ agentRef: { nodeId: "computer-b", agentId: "reviewer" } });
  expect(remoteProvidersList).toHaveBeenCalledWith({ nodeId: "computer-b" });
});

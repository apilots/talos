import { readFileSync, writeFileSync } from "node:fs";
import type { AppProtocol, TalosClient } from "./index";

function publicOperation(client: TalosClient, operation: string) {
  // Map public naming differences only. The generated catalog supplies the operations and wire routes.
  const groups: Record<string, Record<string, unknown>> = {
    agent: client.agents, agentProvider: client.agentProviders, agentTeam: client.agentTeams,
    automation: client.automation, builtinJob: client.builtinJobs, computer: client.computers,
    profile: client.profile, trajectory: client.trajectory, session: client.sessions, project: client.projects,
    "git/worktree": { manage: client.fs.gitWorktree }, "git/checkout": { read: client.fs.gitCheckout },
    "git/worktree/inventory": { list: client.fs.gitWorktreeInventoryList, remove: client.fs.gitWorktreeInventoryRemove },
    "fs/directory": client.fs.directory, turn: { ...client.turns, interrupt: client.sessions.cancel },
    messageQueue: client.messageQueue, model: client.models, config: client.config, file: client.files,
    "memory/file": { list: client.memory.list, read: client.memory.get, write: client.memory.put },
    "memory/entry": { list: client.memory.listEntries }, memory: { search: client.memory.search, get: client.memory.getEntry },
    workspace: client.workspaceDocs, "workspace/doc": client.workspaceDocs, skills: client.skills,
    "plugin/source": client.plugin.sources, plugin: client.plugin, browser: client.browser, desktop: client.desktop,
    "mcp/server": client.mcp, "mcp/server/credentials": { update: client.mcp.updateCredentials },
    "mcp/server/auth": { start: client.mcp.startAuthentication, read: client.mcp.readAuthentication },
    swarm: client.swarm, auth: client.auth, user: client.user,
  };
  const split = operation.lastIndexOf("/");
  return groups[operation.slice(0, split)][operation.slice(split + 1)] as (params: object) => Promise<unknown>;
}

async function desktopFrame(socket: WebSocket): Promise<number[]> {
  socket.binaryType = "arraybuffer";
  try {
    return await new Promise<number[]>((resolve, reject) => {
      socket.onmessage = ({ data }) => {
        if (data instanceof ArrayBuffer) resolve([...new Uint8Array(data)]);
        else reject(new Error("Expected a binary desktop frame"));
      };
      socket.onerror = socket.onclose = () => reject(new Error("Desktop stream interrupted"));
    });
  } finally {
    socket.close();
  }
}

async function invoke(client: TalosClient, operation: string, params: object) {
  switch (operation) {
    case "auth/mcpOauthCallback":
      return client.auth.mcpOauthCallbackUrl(params as Parameters<typeof client.auth.mcpOauthCallbackUrl>[0]);
    case "stream/desktop":
      return desktopFrame(client.desktop.connect(await publicOperation(client, "desktop/open")(params) as AppProtocol.DesktopViewGrant));
    case "transfer/llmConfigRead":
      return client.llm.get(params);
    case "transfer/llmConfigWrite":
      return client.llm.update(params as AppProtocol.LlmConfig);
    case "config/get":
    case "config/delete": {
      const { path, nodeId } = params as AppProtocol.ConfigGetRequest;
      return client.config[operation === "config/get" ? "get" : "delete"](path, { nodeId: nodeId ?? undefined });
    }
    case "config/update": {
      const { value, nodeId } = params as AppProtocol.ConfigUpdateRequest;
      return client.config.update(value, { nodeId: nodeId ?? undefined });
    }
    case "file/upload": {
      const { request, dataBase64 } = params as AppProtocol.FileUploadParams;
      return client.files.upload(request, Buffer.from(dataBase64, "base64"));
    }
    case "file/content": {
      const { file, data } = await client.files.content(params as AppProtocol.FileReadRequest);
      return { file, dataBase64: Buffer.from(data).toString("base64") };
    }
    case "workspace/doc/read": {
      const { kind, ...target } = params as AppProtocol.WorkspaceDocReadRequest;
      return client.workspaceDocs.get(kind, target);
    }
    case "workspace/doc/write": {
      const { kind, content, expected_version, ...target } = params as AppProtocol.WorkspaceDocWriteRequest;
      return client.workspaceDocs.put(kind, {
        content,
        base_version: expected_version == null
          ? { mode: "must_not_exist" }
          : { mode: "match", version_token: expected_version },
      }, target);
    }
    default:
      return publicOperation(client, operation)(params);
  }
}

export async function runPositiveOperations(client: TalosClient): Promise<void> {
  const { TALOS_S3_CASES, TALOS_S3_RESULTS } = process.env;
  if (!TALOS_S3_CASES || !TALOS_S3_RESULTS) throw new Error("Missing positive operation paths");
  type Call = { id: string; op: string; params: object };
  const cases = JSON.parse(readFileSync(TALOS_S3_CASES, "utf8")) as Record<string, object> | Call[][];
  const results: Record<string, unknown> = {};
  const waves = Array.isArray(cases) ? cases : Object.keys(cases).sort().map(
    op => [{ id: op, op, params: cases[op] }],
  );
  for (const wave of waves) {
    await Promise.all(wave.map(async ({ id, op, params }) => {
      results[id] = await invoke(client, op, params);
    }));
  }
  writeFileSync(TALOS_S3_RESULTS, JSON.stringify(results));
}

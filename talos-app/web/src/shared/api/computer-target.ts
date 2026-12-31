import type { TalosWebClient } from "./client";

/** Display the addressed product instead of its private local execution alias. */
export function productComputerRecord<T extends { nodeId: string }>(record: T, computerId?: string): T {
  return record.nodeId === "local" && computerId && computerId !== "local"
    ? { ...record, nodeId: computerId } : record;
}

/** Bind the selected Computer once; immutable Session APIs retain their own identity. */
export function bindComputerTarget(
  client: TalosWebClient,
  nodeId: string,
  resolve?: (nodeId: string) => Promise<TalosWebClient>,
): TalosWebClient {
  const scoped = nodeId === "local" ? client : client.forComputer?.(nodeId) ?? client;
  return bindComputerRequests(scoped, nodeId, resolve);
}

/** Adapt request defaults and local aliases on an already scoped transport. */
export function bindComputerRequests(
  client: TalosWebClient,
  nodeId: string,
  resolve?: (nodeId: string) => Promise<TalosWebClient>,
): TalosWebClient {
  const target = { nodeId };
  const owner = (request?: { nodeId?: string | null }) =>
    resolve ? resolve(request?.nodeId ?? nodeId).then(owner => owner.forComputer?.(request?.nodeId ?? nodeId) ?? owner) : client;
  let files: TalosWebClient["files"] | undefined;
  let preview: TalosWebClient["files"]["preview"] | undefined;
  let sessions: TalosWebClient["sessions"] | undefined;
  let desktop: TalosWebClient["desktop"] | undefined;
  const bindings: Partial<TalosWebClient> = {
    get files() {
      return files ??= new Proxy(client.files, {
        get: (source, key, receiver): unknown => key === "preview" ? preview ??= {
          ...source.preview,
          prepare: async request => {
            if (request.source.kind === "sessionPath") return client.files.preview.prepare(request);
            const source = { ...request.source, nodeId: request.source.nodeId ?? nodeId };
            return (await owner(source)).files.preview.prepare({ ...request, source });
          },
        } : Reflect.get(source, key, receiver),
      });
    },
    profile: { read: async request => (await owner(request)).profile.read({ ...request, nodeId: request?.nodeId ?? nodeId }) },
    models: { list: async request => (await owner(request)).models.list({ ...target, ...request }) },
    llm: {
      get: async request => (await owner(request)).llm.get({ ...target, ...request }),
      update: async (value, request) => (await owner(request)).llm.update(value, { ...target, ...request }),
    },
    config: {
      get: async (path, request) => (await owner(request)).config.get(path, { ...target, ...request }),
      update: async (value, request) => (await owner(request)).config.update(value, { ...target, ...request }),
    },
    get sessions() {
      return sessions ??= {
        ...client.sessions,
        get: async request => {
          const response = await client.sessions.get(request);
          return { ...response, session: productComputerRecord(response.session, nodeId) };
        },
        list: async (request, signal) => {
          const response = await (await owner(request)).sessions.list({ projectId: null, limit: null, offset: null, ...target, ...request }, signal);
          return { ...response, sessions: response.sessions.map(session => productComputerRecord(session, request?.nodeId ?? nodeId)) };
        },
        patch: async request => {
          const response = await client.sessions.patch(request);
          return { ...response, session: productComputerRecord(response.session, nodeId) };
        },
        compact: async request => {
          const response = await client.sessions.compact(request);
          return { ...response, session: productComputerRecord(response.session, nodeId) };
        },
        fork: async request => productComputerRecord(await client.sessions.fork(request), nodeId),
        clear: async request => {
          const response = await client.sessions.clear(request);
          return { ...response, session: productComputerRecord(response.session, nodeId) };
        },
      };
    },
    projects: {
      list: async request => {
        const response = await (await owner(request)).projects.list({ ...target, ...request });
        return { ...response, projects: response.projects.map(project => productComputerRecord(project, request?.nodeId ?? nodeId)) };
      },
      create: async request => {
        const response = await (await owner(request)).projects.create({ ...target, ...request });
        return { ...response, project: productComputerRecord(response.project, request.nodeId ?? nodeId) };
      },
      patch: async request => {
        const response = await (await owner()).projects.patch(request);
        return { ...response, project: productComputerRecord(response.project, nodeId) };
      },
      delete: async request => (await owner()).projects.delete(request),
    },
    fs: {
      gitCheckout: async request => (await owner()).fs.gitCheckout(request),
      gitWorktree: async request => (await owner()).fs.gitWorktree(request),
      gitWorktreeInventoryList: async (request = {}) =>
        (await owner(request)).fs.gitWorktreeInventoryList({ ...target, ...request }),
      gitWorktreeInventoryRemove: async request =>
        (await owner(request)).fs.gitWorktreeInventoryRemove({ ...target, ...request }),
      directory: {
        read: async request => (await owner(request)).fs.directory.read({ path: null, ...target, ...request }),
        create: async request => (await owner(request)).fs.directory.create({ ...target, ...request }),
      },
    },
    memory: {
      list: async request => (await owner(request)).memory.list({ ...target, ...request }),
      get: async request => (await owner(request)).memory.get({ ...target, ...request }),
      put: async request => (await owner(request)).memory.put({ ...target, ...request }),
      listEntries: async (request, options) => (await owner(request)).memory.listEntries({ ...target, ...request }, options),
      search: async (request, options) => (await owner(request)).memory.search({ ...target, ...request }, options),
      getEntry: async request => (await owner(request)).memory.getEntry({ ...target, ...request }),
    },
    workspaceDocs: {
      info: async request => (await owner(request)).workspaceDocs.info({ ...target, ...request }),
      get: async (kind, request) => (await owner(request)).workspaceDocs.get(kind, { ...target, ...request }),
      put: async (kind, body, request) => (await owner(request)).workspaceDocs.put(kind, body, { ...target, ...request }),
    },
    skills: {
      list: async request => (await owner(request)).skills.list({ include_disabled: false, ...target, ...request }),
      suggest: async request => (await owner(request)).skills.suggest({ ...target, ...request }),
      read: async request => (await owner(request)).skills.read({ ...target, ...request }),
    },
    get desktop() {
      return desktop ??= { ...client.desktop, open: async request => (await owner()).desktop.open({ ...request, nodeId }) };
    },
    browser: { operate: async request => (await owner()).browser.operate({ ...request, nodeId }) },
    mcp: {
      list: async request => (await owner(request)).mcp.list({ ...target, ...request }),
      import: async request => (await owner(request)).mcp.import({ ...target, ...request }),
      startAuthentication: async request => (await owner(request)).mcp.startAuthentication({ ...target, ...request }),
      readAuthentication: async request => (await owner(request)).mcp.readAuthentication({ ...target, ...request }),
      updateCredentials: async request => (await owner(request)).mcp.updateCredentials({ ...target, ...request }),
    },
    plugin: {
      search: async request => (await owner(request)).plugin.search({ ...target, ...request }),
      list: async request => (await owner(request)).plugin.list({ ...target, ...request }),
      read: async request => (await owner(request)).plugin.read({ ...target, ...request }),
      install: async request => (await owner(request)).plugin.install({ ...target, ...request }),
      update: async request => (await owner(request)).plugin.update({ ...target, ...request }),
      uninstall: async request => (await owner(request)).plugin.uninstall({ ...target, ...request }),
      enable: async request => (await owner(request)).plugin.enable({ ...target, ...request }),
      disable: async request => (await owner(request)).plugin.disable({ ...target, ...request }),
      sources: { add: async request => (await owner(request)).plugin.sources.add({ ...target, ...request }) },
    },
  };
  return new Proxy(client, {
    get: (source, key, receiver): unknown => Object.hasOwn(bindings, key)
      ? Reflect.get(bindings, key) : Reflect.get(source, key, receiver),
  });
}

/** Defer ownership lookup without restricting routing to only a subset of APIs. */
export function deferProductClient(local: TalosWebClient, resolve: () => Promise<TalosWebClient>): TalosWebClient {
  const productNamespaces = new Set(["agents", "agentProviders", "agentTeams", "trajectory", "swarm", "automation", "builtinJobs", "profile", "llm", "config", "models", "sessions", "messageQueue", "projects", "artifacts", "files", "fs", "memory", "workspaceDocs", "skills", "desktop", "browser", "mcp", "plugin", "turns"]);
  const member = (source: unknown, path: PropertyKey[]): unknown => path.reduce((value, key) => Reflect.get(value as object, key), source);
  const namespace = (path: PropertyKey[]): object => new Proxy({}, {
    ownKeys: () => Reflect.ownKeys(member(local, path) as object),
    getOwnPropertyDescriptor: (_, key) => {
      const descriptor = Reflect.getOwnPropertyDescriptor(member(local, path) as object, key);
      return descriptor ? { ...descriptor, configurable: true } : undefined;
    },
    get: (_, key) => {
      const next = [...path, key];
      const value = member(local, next);
      // Prepared preview descriptors already carry presentation identity.
      if ((path[0] === "desktop" && key === "connect") ||
        (path[0] === "files" && path[1] === "preview" && (key === "resourceUrl" || key === "resolvePath"))) return value;
      return typeof value === "function"
        ? async (...args: unknown[]) => {
            const client = await resolve();
            const parent = member(client, path);
            const callable: unknown = Reflect.get(parent as object, key);
            if (typeof callable !== "function") throw new Error("Product method is unavailable.");
            return Reflect.apply(callable as (this: unknown, ...args: unknown[]) => unknown, parent, args);
          }
        : namespace(next);
    },
  });
  return new Proxy(local, {
    get: (source, key, receiver): unknown => {
      if (key === "computers") {
        return { ...source.computers, local: async () => (await resolve()).computers.local() };
      }
      const value: unknown = typeof key === "string" && productNamespaces.has(key)
        ? namespace([key]) : Reflect.get(source, key, receiver);
      return value;
    },
  });
}

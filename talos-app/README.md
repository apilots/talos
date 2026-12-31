# Talos application workspace

[Chinese](README_zh.md)

The React Web UI, Electron Desktop shell and [TypeScript SDK](../sdk/README.md)
share one pnpm workspace. Run the commands below from the repository root.

## Requirements

- Node.js 24 recommended; 20.19.0 is the minimum supported 20.x release
- pnpm 9.14.4 or a compatible repository version

## Run the Web UI

Start the server and Web UI in separate terminals:

```bash
just dev-server
just dev-web
```

The development UI is available at `http://127.0.0.1:5173` and connects to the
Talos server at `http://127.0.0.1:8080` by default.

## Run Desktop

```bash
pnpm --dir talos-app desktop:dev
pnpm --dir talos-app desktop:check
```

Desktop starts `app-server` in the Electron main process and communicates over
JSON-RPC stdio. Renderer code uses the typed preload bridge and cannot access
Node.js or the filesystem directly.

## Validate

```bash
pnpm --dir talos-app lint
pnpm --dir talos-app test
pnpm --dir talos-app typecheck
pnpm --dir talos-app build
pnpm --dir talos-app check:repo
```

Use package filters for local iteration. See the [SDK guide](../sdk/README.md)
for protocol generation, transport ownership and client boundaries.

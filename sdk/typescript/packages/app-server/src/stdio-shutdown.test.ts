import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, it } from "vitest";
import { JsonRpcStdioTransport } from "./stdio";

it("allows the host to finish Computer cleanup on stdin EOF before process exit", async () => {
  const directory = await mkdtemp(path.join(tmpdir(), "talos-stdio-shutdown-"));
  const marker = path.join(directory, "cleanup.txt");
  const transport = new JsonRpcStdioTransport({
    command: process.execPath,
    args: ["-e", `const fs = require("node:fs");
      process.on("SIGTERM", () => process.exit(9));
      process.stdin.resume();
      process.stdin.on("end", () => {
        fs.writeFileSync(process.argv[1], "Computer unregistered");
        process.exit(0);
      });`, marker],
  });
  const exits: Array<{ code: number | null; signal: NodeJS.Signals | null }> = [];
  transport.onExit((status) => exits.push(status));
  try {
    transport.start();
    await Promise.all([transport.close(), transport.close()]);
    expect(await readFile(marker, "utf8")).toBe("Computer unregistered");
    expect(exits).toEqual([{ code: 0, signal: null }]);
  } finally {
    await transport.close();
    await rm(directory, { recursive: true, force: true });
  }
});

it("reports a failed host cleanup instead of resolving shutdown successfully", async () => {
  const transport = new JsonRpcStdioTransport({ command: process.execPath,
    args: ["-e", 'process.stdin.resume(); process.stdin.on("end", () => process.exit(1));'],
  });
  transport.start();
  await expect(transport.close()).rejects.toThrow("App-server exited before graceful shutdown completed.");
});

it("passes runtime overrides to the child without forwarding unrelated credentials", async () => {
  const directory = await mkdtemp(path.join(tmpdir(), "talos-stdio-environment-"));
  const marker = path.join(directory, "environment.json");
  const transport = new JsonRpcStdioTransport({
    command: process.execPath,
    args: ["-e", `const fs = require("node:fs");
      process.stdin.resume();
      process.stdin.on("end", () => {
        fs.writeFileSync(process.argv[1], JSON.stringify({
          javaHome: process.env.JAVA_HOME,
          zdotdir: process.env.ZDOTDIR,
          secret: process.env.CLIENT_SECRET ?? null,
        }));
      });`, marker],
    env: { JAVA_HOME: "/fixture/java", ZDOTDIR: "/fixture/zsh", CLIENT_SECRET: "private" },
  });
  try {
    transport.start();
    await transport.close();
    expect(JSON.parse(await readFile(marker, "utf8")) as unknown).toEqual({
      javaHome: "/fixture/java", zdotdir: "/fixture/zsh", secret: null,
    });
  } finally {
    await transport.close();
    await rm(directory, { recursive: true, force: true });
  }
});

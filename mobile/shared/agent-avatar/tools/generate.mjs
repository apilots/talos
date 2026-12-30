// Build the native asset catalog from the checked-out Web implementation.
// Requires the workspace's web dependencies and a local Chromium installation.
import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync } from "node:fs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../../../..");
const web = join(root, "talos-app/web");
const assets = process.env.AVATAR_OUTPUT ?? resolve(here, "../assets");
const vite = createRequire(join(web, "package.json")).resolve("vite");
const { buildSync } = createRequire(vite)("esbuild");
const chrome = process.env.CHROME_BIN ?? (process.platform === "darwin"
  ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" : "chromium");
const output = process.env.AVATAR_OUTPUT ?? join(root, "output");
mkdirSync(output, { recursive: true });
const temp = mkdtempSync(join(output, "avatar-build-"));
try {
  // Pull only the status constants. Importing agent-status directly would run the app's store.
  const agents = join(web, "src/features/agents");
  const status = readFileSync(join(agents, "agent-status.ts"), "utf8")
    .match(/export const activityStatuses = \[.*?\] as const;/s);
  if (!status) throw Error("Check the Web avatar status list");
  const durations = readFileSync(join(agents, "avatar-motion.ts"), "utf8")
    .match(/const durations = \{.*?\};/s);
  if (!durations) throw Error("Check the Web avatar gesture durations");
  const source = readFileSync(join(here, "sample.ts"), "utf8")
    .replace('import { activityStatuses } from "./agent-status";', status[0])
    .replace("declare const durations: Record<Action, number>;", durations[0]);
  buildSync({
    stdin: { contents: source, loader: "ts", resolveDir: agents },
    outfile: join(temp, "sample.js"), bundle: true, loader: { ".webp": "dataurl" },
  });
  const page = join(temp, "index.html");
  writeFileSync(page, '<!doctype html><meta charset="utf-8"><body><script src="sample.js"></script>');
  const run = () => execFileSync(chrome, [
    "--headless", "--disable-background-networking", "--disable-extensions", "--mute-audio",
    "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--virtual-time-budget=60000",
    "--user-data-dir=" + join(temp, "profile"), "--dump-dom", pathToFileURL(page).href,
  ], { maxBuffer: 80 * 1024 * 1024, encoding: "utf8" });
  let output = run();
  // The virtual clock may finish before both source sheets have decoded.
  if (!output.includes("<pre>")) output = run();
  if (!output.includes("<pre>")) throw Error(output.slice(-480));
  const { manifest, atlases } = JSON.parse(output.split("<pre>")[1].split("</pre>")[0]);
  mkdirSync(assets, { recursive: true });
  const { shapes, colors, materials, characters, tracks, states } = manifest;
  if (states.length !== 11 || colors.length !== 12 || states.some(s => tracks[s].length !== 126)) {
    throw Error("Review the native pose contract");
  }
  for (const id of [...characters, ...shapes.flatMap(s => materials.map(m => s + "-" + m))]) {
    if (!/^[a-zA-Z0-9-]+$/.test(id)) throw Error("Unexpected atlas id");
    const bytes = Buffer.from(atlases[id], "base64");
    if (bytes.toString("ascii", 8, 12) !== "WEBP" || bytes.length >= 500 * 1024) throw Error(id);
    writeFileSync(join(assets, id + ".webp"), bytes);
  }
  writeFileSync(join(assets, "manifest.json"), JSON.stringify(manifest) + "\n");
  console.log(Object.keys(atlases).length, "atlases,", Object.keys(tracks).length, "tracks");
} finally {
  rmSync(temp, { recursive: true, force: true });
}

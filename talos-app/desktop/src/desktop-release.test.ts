import { createHash } from "node:crypto";
import { chmod, mkdtemp, readFile, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { imageTarget, replaceImage } from "./app-image-update";
import { checkRelease, downloadRelease, newerRelease, selectRelease } from "./desktop-release";

const suffix = "-macos-arm64.dmg";
const version = "0.1.21-1";
const sha256 = createHash("sha256").update("abc").digest("hex");
const asset = { name: "Talos-Desktop-" + version + suffix, url: "https://example.org/ignored", size: 3, sha256 };
const manifest = { version, tag: "v" + version, assets: [asset] };
let directory: string;
let file: string;
beforeEach(async () => {
  directory = await realpath(await mkdtemp(path.join(tmpdir(), "desktop-update-")));
  file = path.join(directory, asset.name);
});
afterEach(async () => {
  vi.unstubAllGlobals();
  await rm(directory, { recursive: true, force: true });
});

it.each([
  ["0.1.22-nightly.20261229", "0.1.21-10", true],
  ["0.1.22-nightly.20261230", "0.1.22-nightly.20261229", true],
  ["0.1.22", "0.1.22-nightly.20261230", true],
  ["0.1.22-nightly.20261230", "0.1.22", false],
  ["0.1.22-nightly.123", "0.1.21", false],
  ["0.1.21-1", "0.1.21", true], ["0.1.21-10", "0.1.21-9", true], ["0.1.22", "0.1.21-10", true],
  ["0.1.21", "0.1.21-1", false], ["0.1.21", "0.1.21", false], ["0.1.22-SNAPSHOT", "0.1.21", false],
  ["0.1.21-0", "0.1.21", false], ["0.1.22", "0.1.21-SNAPSHOT", false],
])("compares %s against %s", (candidate, current, newer) => {
  expect(newerRelease(candidate, current)).toBe(newer);
});

it("accepts only the exact platform asset for a matching release tag", () => {
  const select = (value: unknown) => selectRelease(value, "0.1.21", suffix);
  expect(select(manifest)).toEqual({ version, name: asset.name, size: 3, sha256 });
  expect(select({ ...manifest, tag: "v0.1.21" })).toBeNull();
  expect(select({ ...manifest, assets: [asset, asset] })).toBeNull();
  for (const patch of [{ name: asset.name + ".blockmap" }, { size: -1 }, { sha256: "" }, { size: "3" }]) {
    expect(select({ ...manifest, assets: [{ ...asset, ...patch }] })).toBeNull();
  }
});

it.each([
  ["x64", "amd64", "/opt/Talos/talos-desktop", "deb"],
  ["x64", "amd64", "/tmp/.mount_Talos/talos-desktop", "AppImage"],
  ["arm64", "arm64", "/opt/Talos/talos-desktop", "deb"],
  ["arm64", "arm64", "/tmp/.mount_Talos/talos-desktop", "AppImage"],
])("selects the native Linux update for %s (%s) at %s", async (arch, packageArch, execPath, extension) => {
  vi.stubGlobal("process", Object.create(process, {
    platform: { value: "linux" }, arch: { value: arch }, execPath: { value: execPath },
  }));
  const assets = ["amd64", "arm64"].flatMap(cpu => ["AppImage", "deb"].map(ext => ({
    ...asset, name: `Talos-Desktop-${version}-linux-${cpu}.${ext}`,
  })));
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ ...manifest, assets })));
  expect((await checkRelease("0.1.21"))?.name).toBe(`Talos-Desktop-${version}-linux-${packageArch}.${extension}`);
});

it("uses the GitHub release path, reports progress and saves only verified bytes", async () => {
  const request = vi.fn().mockResolvedValue(new Response("abc"));
  vi.stubGlobal("fetch", request);
  const progress = vi.fn();
  await downloadRelease(selectRelease(manifest, "0.1.21", suffix)!, file, progress);
  expect(request.mock.calls[0][0]).toBe("https://github.com/apilots/talos/releases/download/v0.1.21-1/" + asset.name);
  expect(progress).toHaveBeenLastCalledWith(100);
  expect(await readFile(file, "utf8")).toBe("abc");
});

it.each(["ab", "abd", "abcd", "redirect"])("rejects invalid download %s and removes partial files", async body => {
  const request = vi.fn().mockResolvedValue(body === "redirect" ? Response.redirect(asset.url) : new Response(body));
  vi.stubGlobal("fetch", request);
  await expect(downloadRelease({ ...asset, version }, file, vi.fn())).rejects.toThrow();
  await expect(readFile(file)).rejects.toMatchObject({ code: "ENOENT" });
  expect(request).toHaveBeenCalledOnce();
});

it("replaces only the original writable AppImage and verifies the staged copy", async () => {
  const image = path.join(directory, "Talos.AppImage");
  const header = Buffer.from([127, 69, 76, 70, 0, 0, 0, 0, 65, 73, 2]);
  await writeFile(image, header, { mode: 0o755 });
  const alias = path.join(directory, "Link.AppImage");
  await symlink(image, alias);
  expect(await imageTarget(alias)).toBeNull();
  if (process.getuid?.() === 0 || !process.getuid) {
    expect(await imageTarget(image)).toBeNull();
    return;
  }
  const target = await imageTarget(image);
  expect(target).not.toBeNull();
  await writeFile(file, "bad");
  await expect(replaceImage(target!, file, sha256)).rejects.toThrow("verification");
  expect(await readFile(image)).toEqual(header);
  await writeFile(file, "abc");
  await chmod(image, 0o777);
  await expect(replaceImage(target!, file, sha256)).rejects.toThrow("changed");
  await chmod(image, 0o755);
  await replaceImage((await imageTarget(image))!, file, sha256);
  expect(await readFile(image, "utf8")).toBe("abc");
});

it("streams multiple chunks after trusted redirects and verifies the complete digest", async () => {
  const body = new ReadableStream({
    start(controller) {
      controller.enqueue(Buffer.from("a"));
      controller.enqueue(Buffer.from("bc"));
      controller.close();
    },
  });
  vi.stubGlobal("fetch", vi.fn()
    .mockResolvedValueOnce(Response.redirect("https://github.com/example"))
    .mockResolvedValueOnce(Response.redirect("https://objects.githubusercontent.com/asset"))
    .mockResolvedValueOnce(new Response(body)));
  const progress = vi.fn();
  await downloadRelease(selectRelease(manifest, "0.1.21", suffix)!, file, progress);
  expect(progress.mock.calls.flat()).toEqual([33, 99, 100]);
  expect(await readFile(file, "utf8")).toBe("abc");
});

it.each([300, 302])("limits redirects and rejects non-redirect HTTP responses (%i)", async status => {
  const request = vi.fn().mockImplementation(() => new Response(null, { status, headers: { location: "https://github.com/loop" } }));
  vi.stubGlobal("fetch", request);
  await expect(downloadRelease(selectRelease(manifest, "0.1.21", suffix)!, file, vi.fn())).rejects.toThrow();
  expect(request).toHaveBeenCalledTimes(status === 302 ? 5 : 1);
});

it("isolates Stable, discovers published Nightlies and prefers a newer stable build", async () => {
  vi.stubGlobal("process", Object.create(process, {
    platform: { value: "darwin" }, arch: { value: "arm64" },
  }));
  const preview = "0.1.22-nightly.20261229";
  const build = (value: string, tag: string) => ({
    version: value, tag, assets: [{ ...asset, name: "Talos-Desktop-" + value + suffix }],
  });
  const nightly = build(preview, preview);
  expect(selectRelease(nightly, version, suffix)).toBeNull();
  let stable = manifest;
  const request = vi.fn((url: string) => {
    if (url.includes("/latest/")) return Response.json(stable);
    if (url.startsWith("https://api.github.com/")) return Response.json([
      { draft: true, prerelease: true, tag_name: "0.1.23-nightly.20261230" },
      { draft: false, prerelease: true, tag_name: preview },
      { draft: false, prerelease: true, tag_name: "0.1.22-nightly.20261228" },
    ]);
    if (url.endsWith("/download/" + preview + "/manifest.json")) return Response.json(nightly);
    return new Response("abc");
  });
  vi.stubGlobal("fetch", request);
  expect(await checkRelease(preview)).toBeNull();
  expect(request).toHaveBeenCalledOnce();
  const update = await checkRelease("0.1.21", "nightly");
  expect(update?.version).toBe(preview);
  await downloadRelease(update!, file, vi.fn());
  expect(request.mock.lastCall?.[0]).toContain("/download/" + preview + "/" + nightly.assets[0].name);
  stable = build("0.1.22", "v0.1.22");
  expect((await checkRelease(version, "nightly"))?.version).toBe("0.1.22");
  expect((await checkRelease(preview))?.version).toBe("0.1.22");
});

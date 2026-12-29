import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import metadata from "../package.json" with { type: "json" };
import catalog from "../../shared/app-icons/catalog.json" with { type: "json" };
import { appIconAssetPath } from "../../shared/app-icons/assets.mjs";
import { linuxPackage } from "./linux-package.mjs";

const { arch, unpacked } = linuxPackage();

// Package the same Electron tree as AppImage. Keep numeric maintenance revisions
// newer than their base version (electron-builder's deb target converts '-' to '~').
const output = process.env.TALOS_DESKTOP_PACKAGE_DIR ?? "../../dist/products/dev/desktop-linux";
const stage = mkdtempSync(path.join(output, ".deb-"));
const { version, name, description, homepage, desktopName } = metadata;
const binary = "/opt/Talos/" + name;
const artifact = path.join(output, `Talos-Desktop-${version}-linux-${arch}.deb`);
try {
  cpSync("scripts/deb", stage, { recursive: true });
  cpSync(path.join(output, unpacked), path.join(stage, "opt/Talos"), { recursive: true, verbatimSymlinks: true });
  cpSync(path.join("dist", appIconAssetPath(catalog.defaultId, "native")), path.join(stage, "usr/share/pixmaps", name + ".png"));
  const entry = path.join(stage, "usr/share/applications", desktopName);
  mkdirSync(path.dirname(entry), { recursive: true });
  writeFileSync(entry, `[Desktop Entry]
Type=Application
Name=Talos
Exec=${binary}
Icon=${name}
StartupWMClass=${name}
Categories=Utility;
Terminal=false
`);
  writeFileSync(path.join(stage, "DEBIAN/control"), `Package: ${name}
Version: ${version.replace("-SNAPSHOT", "~SNAPSHOT").replace("-nightly.", "~nightly.")}
Architecture: ${arch}
Section: utils
Priority: optional
Maintainer: Talos <apilots@users.noreply.github.com>
Homepage: ${homepage}
Depends: libgtk-3-0t64 | libgtk-3-0, libnss3, libasound2t64 | libasound2, libgbm1, libxss1, libxtst6, xdg-utils, libnotify4, libx11-xcb1, libdrm2
Description: ${description}
`);
  // Neither the executable nor its parent directories may be user-writable.
  execFileSync("chmod", ["-R", "go+rX,go-w,a-s", stage]);
  execFileSync("chmod", ["755", stage]);
  execFileSync("dpkg-deb", ["--root-owner-group", "-Zzstd", "-z6", "--build", stage, artifact], { stdio: "inherit" });
} finally {
  rmSync(stage, { recursive: true, force: true });
}

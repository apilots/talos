const path = require("node:path");
const { defaultId } = require("../shared/app-icons/catalog.json");
const { appIconAssetPath } = require("../shared/app-icons/assets.mjs");

const repoRoot = path.resolve(__dirname, "../..");
const packageTarget = process.env.TALOS_DESKTOP_PACKAGE_TARGET ?? "desktop-mac";
const outputDir = process.env.TALOS_DESKTOP_PACKAGE_DIR ?? path.join(repoRoot, `dist/products/dev/${packageTarget}`);
const releaseBuild = process.env.TALOS_DESKTOP_RELEASE === "1";
const macEntitlements = path.join(repoRoot, "build/desktop/mac/entitlements.mac.plist");
const appIcon = path.join(__dirname, "dist", appIconAssetPath(defaultId, "native"));
const dmgBackground = path.join(repoRoot, "build/desktop/dmg/background.png");
const { linuxPackage } = require("./scripts/linux-package.mjs");
const { arch: packageArch, electronArch: electronBuilderArch } = linuxPackage();

module.exports = {
  appId: "ai.talos.desktop",
  productName: "Talos",
  copyright: "Copyright © 2026 Talos",
  directories: {
    output: outputDir,
  },
  files: [
    "dist/**/*",
    "package.json",
    {
      from: "../web/dist",
      to: "web/dist",
      filter: ["**/*"],
    },
  ],
  extraResources: [
    {
      from: "resources/plugins",
      to: "plugins",
      filter: ["**/*"],
    },
    {
      from: "resources/app-server",
      to: "app-server",
      filter: ["**/*"],
    },
    {
      from: "resources/conf",
      to: "conf",
      filter: ["**/*"],
    },
    {
      from: path.join(repoRoot, "LICENSE"),
      to: "licenses/LICENSE",
    },
    {
      from: path.join(repoRoot, "NOTICE"),
      to: "licenses/NOTICE",
    },
    {
      from: path.join(repoRoot, "THIRD_PARTY_NOTICES"),
      to: "licenses/THIRD_PARTY_NOTICES",
    },
  ],
  asar: true,
  // Native application tools execute package resources and require a real cwd.
  asarUnpack: ["node_modules/**/*"],
  mac: {
    icon: appIcon,
    category: "public.app-category.productivity",
    hardenedRuntime: releaseBuild,
    gatekeeperAssess: false,
    entitlements: releaseBuild ? macEntitlements : undefined,
    entitlementsInherit: releaseBuild ? macEntitlements : undefined,
    notarize: releaseBuild
      ? {
          teamId: process.env.APPLE_TEAM_ID,
        }
      : false,
    target: [
      {
        target: "dmg",
        arch: ["arm64"],
      },
    ],
  },
  dmg: {
    artifactName: "Talos-Desktop-${version}-macos-${arch}.${ext}",
    background: dmgBackground,
    contents: [
      {
        x: 140,
        y: 205,
        type: "file",
      },
      {
        x: 400,
        y: 205,
        type: "link",
        path: "/Applications",
      },
    ],
    iconSize: 108,
    iconTextSize: 12,
    title: "Talos",
    window: {
      width: 540,
      height: 380,
    },
  },
  appImage: {
    // Override electron-builder's default --no-sandbox in the embedded launcher.
    executableArgs: ["--class=talos-desktop"],
  },
  linux: {
    icon: appIcon,
    category: "Utility",
    executableName: "talos-desktop",
    desktop: { entry: { StartupWMClass: "talos-desktop" } },
    artifactName: `Talos-Desktop-\${version}-linux-${packageArch}.\${ext}`,
    target: [
      {
        target: "AppImage",
        arch: [electronBuilderArch],
      },
    ],
  },
};

// The Rust resources and Electron must target the same native runner.
export function linuxPackage() {
  const arch = process.env.TALOS_PACKAGE_ARCH ?? (process.arch === "x64" ? "amd64" : process.arch);
  switch (arch) {
    case "amd64":
      return { arch, electronArch: "x64", unpacked: "linux-unpacked" };
    case "arm64":
      return { arch, electronArch: "arm64", unpacked: "linux-arm64-unpacked" };
    default:
      throw new Error(`Unsupported Linux Desktop architecture: ${arch}`);
  }
}

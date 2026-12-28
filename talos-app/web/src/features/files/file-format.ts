import type { FileInfo } from "@talos/sdk-browser";

export type FileCategory = "all" | "document" | "code" | "image" | "data" | "media";

export function getFileExtension(filename: string) {
  return filename.split(".").at(-1)?.toLowerCase() ?? "";
}

export function classifyFile(file: FileInfo): FileCategory {
  const extension = getFileExtension(file.originalFilename);
  if (["rs", "ts", "tsx", "py", "js", "jsx", "css", "html", "htm", "yaml", "yml"].includes(extension)) {
    return "code";
  }
  if (/^(audio|video)\//.test(file.mimeType)) return "media";
  if (file.mimeType.startsWith("image/")) {
    return "image";
  }
  if (["csv", "json"].includes(extension)) {
    return "data";
  }
  return "document";
}

export function formatFileMeta(updatedAt: number, locale: string) {
  return new Intl.DateTimeFormat(locale, {
    month: "short",
    day: "2-digit",
  }).format(updatedAt * 1000);
}

export function formatFileSize(sizeBytes: number) {
  if (sizeBytes < 1024) {
    return `${sizeBytes} B`;
  }
  if (sizeBytes < 1024 * 1024) {
    return `${(sizeBytes / 1024).toFixed(1)} KiB`;
  }
  return `${(sizeBytes / (1024 * 1024)).toFixed(1)} MiB`;
}

export function parseFileMetadataInput(value: string): Record<string, string> | null {
  if (!value.trim()) {
    return {};
  }
  try {
    const parsed: unknown = JSON.parse(value);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return null;
    }
    return Object.values(parsed).every((item) => typeof item === "string")
      ? (parsed as Record<string, string>)
      : null;
  } catch {
    return null;
  }
}

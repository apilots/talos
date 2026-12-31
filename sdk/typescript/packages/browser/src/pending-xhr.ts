import { vi } from "vitest";

export function installPendingXhr(autoFinish = false) {
  const open = vi.fn();
  const setRequestHeader = vi.fn();
  const abort = vi.fn(function (this: UploadRequest) { this.onabort?.(); });
  const requests: UploadRequest[] = [];
  class UploadRequest {
    onabort: (() => void) | null = null;
    onload: (() => void) | null = null;
    upload = { onprogress: null as ((event: ProgressEvent) => void) | null };
    body: Document | XMLHttpRequestBodyInit | null = null;
    open = open;
    setRequestHeader = setRequestHeader;
    abort = abort;

    constructor() { requests.push(this); }

    send(body: Document | XMLHttpRequestBodyInit | null) {
      this.body = body;
      if (autoFinish) queueMicrotask(() => {
        this.emitProgress(2, 4);
        this.finishWith(200, success);
      });
    }

    emitProgress(loaded: number, total: number) {
      this.upload.onprogress?.({ lengthComputable: true, loaded, total } as ProgressEvent);
    }

    finishWith(status: number, responseText: string) {
      Object.assign(this, { status, responseText, statusText: status === 200 ? "OK" : "No Content" });
      this.onload?.();
    }
  }
  const success = JSON.stringify({ status: "success", data: { file: {} } });
  vi.stubGlobal("XMLHttpRequest", UploadRequest);
  const current = () => requests.at(-1)!;
  return {
    open, setRequestHeader, abort,
    get body() { return current()?.body ?? null; },
    emitProgress: (loaded: number, total: number) => current().emitProgress(loaded, total),
    finish: () => current().finishWith(200, success),
    finishWith: (status: number, text: string) => current().finishWith(status, text),
  };
}

import { useEffect, useMemo, useState } from "react";
import { pdfjs } from "react-pdf";
import { previewResource } from "@/shared/api/preview-resources";

export function usePdfSource(url: string) {
  const options = useMemo(() => {
    const base = new URL(`${import.meta.env.BASE_URL}pdf/`, window.location.href).href;
    return { cMapUrl: `${base}cmaps/`, wasmUrl: `${base}wasm/`, standardFontDataUrl: `${base}standard_fonts/` };
  }, []);
  const plain = useMemo(() => ({ url, withCredentials: false }), [url]);
  const [remote, setRemote] = useState<{ url: string; file?: { range: InstanceType<typeof pdfjs.PDFDataRangeTransport> } }>();
  useEffect(() => {
    const read = previewResource(url);
    if (!read) return;
    const controller = new AbortController();
    const fail = () => { if (!controller.signal.aborted) setRemote({ url }); };
    async function chunk(begin: number, end: number, expectedSize?: number) {
      const response = await read!(controller.signal, `bytes=${begin}-${end - 1}`);
      const returned = response.headers.get("content-range");
      const size = Number(returned?.split("/")[1]);
      const last = Math.min(size, end) - 1;
      if (response.status !== 206 || !Number.isSafeInteger(size) || last < begin ||
          returned !== `bytes ${begin}-${last}/${size}` || (expectedSize !== undefined && expectedSize !== size)) {
        await response.body?.cancel();
        throw new Error("Invalid PDF byte range.");
      }
      const bytes = new Uint8Array(await response.arrayBuffer());
      if (bytes.length !== last - begin + 1) throw new Error("Incomplete PDF range.");
      return { size, bytes };
    }
    void chunk(0, 65536).then(({ size, bytes }) => {
      if (controller.signal.aborted) return;
      const range = new pdfjs.PDFDataRangeTransport(size, bytes);
      range.requestDataRange = (begin, end) => {
        void chunk(begin, end, size).then(result => {
          if (!controller.signal.aborted) range.onDataRange(begin, result.bytes);
        }).catch(fail);
      };
      range.abort = () => controller.abort();
      setRemote({ url, file: { range } });
    }).catch(fail);
    return () => controller.abort();
  }, [url]);
  if (!previewResource(url)) return { file: plain, options };
  return remote?.url === url ? remote.file && { file: remote.file, options } : null;
}

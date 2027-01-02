import { useRef } from "react";

/** A new grant can recover a temporary resource failure. Opaque image errors
 * (including browser-blocked requests) provide no evidence that a retry is safe. */
export function usePreviewImageRecovery(refresh: () => void, failed: () => void) {
  const attempted = useRef(false);
  return (error?: unknown) => {
    if (!attempted.current && error instanceof Response && [408, 502, 503, 504].includes(error.status)) {
      attempted.current = true;
      refresh();
    } else {
      failed();
    }
  };
}

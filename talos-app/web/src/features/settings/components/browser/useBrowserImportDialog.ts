import { useCallback, useEffect, useRef, useState } from "react";
import type {
  BrowserImportCategory,
  BrowserImportResult,
  BrowserImportSelection,
  BrowserImportSource,
} from "@talos/sdk-app-server/desktop";

import { importBrowserData, listBrowserImportSources } from "./browserImportApi";

const DEFAULT_SELECTION: BrowserImportSelection = {
  passwords: true,
  cookies: true,
  history: true,
  extensions: false,
};

export function useBrowserImportDialog(
  open: boolean,
  onImported?: (result: BrowserImportResult) => void,
) {
  const [sources, setSources] = useState<BrowserImportSource[]>([]);
  const [selectedProfileId, setSelectedProfileId] = useState("");
  const [selection, setSelection] = useState<BrowserImportSelection>(DEFAULT_SELECTION);
  const [loading, setLoading] = useState(false);
  const [importing, setImporting] = useState(false);
  const [sourcesError, setSourcesError] = useState<unknown>(null);
  const [importError, setImportError] = useState<unknown>(null);
  const [result, setResult] = useState<BrowserImportResult | null>(null);

  const lifecycleRef = useRef({
    mounted: true,
    open,
    sourcesSeq: 0,
    importSeq: 0,
  });
  const onImportedRef = useRef(onImported);

  lifecycleRef.current.open = open;
  onImportedRef.current = onImported;

  useEffect(() => {
    const lifecycle = lifecycleRef.current;
    lifecycle.mounted = true;
    return () => {
      lifecycle.mounted = false;
      lifecycle.sourcesSeq += 1;
      lifecycle.importSeq += 1;
    };
  }, []);

  const loadSources = useCallback(async () => {
    const lifecycle = lifecycleRef.current;
    const seq = ++lifecycle.sourcesSeq;
    setLoading(true);
    setSourcesError(null);
    setImportError(null);
    try {
      const response = await listBrowserImportSources();
      if (!lifecycle.mounted || !lifecycle.open || seq !== lifecycle.sourcesSeq) return;
      setSources(response.sources);
      setSelectedProfileId((prev) =>
        response.sources.some((s) => s.profileId === prev)
          ? prev
          : (response.sources[0]?.profileId ?? ""),
      );
    } catch (caught) {
      if (!lifecycle.mounted || !lifecycle.open || seq !== lifecycle.sourcesSeq) return;
      setSourcesError(caught);
      setSources([]);
      setSelectedProfileId("");
    } finally {
      if (lifecycle.mounted && seq === lifecycle.sourcesSeq) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    const lifecycle = lifecycleRef.current;
    if (!open) {
      lifecycle.sourcesSeq += 1;
      lifecycle.importSeq += 1;
      setLoading(false);
      setImporting(false);
      return;
    }
    setSelection(DEFAULT_SELECTION);
    setResult(null);
    setSourcesError(null);
    setImportError(null);
    void loadSources();
    return () => {
      lifecycle.sourcesSeq += 1;
      lifecycle.importSeq += 1;
    };
  }, [open, loadSources]);

  const selectedSource = sources.find((s) => s.profileId === selectedProfileId) ?? null;
  const effectiveSelection: BrowserImportSelection = {
    passwords: selection.passwords && (selectedSource?.available.passwords ?? false),
    cookies: selection.cookies && (selectedSource?.available.cookies ?? false),
    history: selection.history && (selectedSource?.available.history ?? false),
    extensions: selection.extensions && (selectedSource?.available.extensions ?? false),
  };
  const anySelected =
    effectiveSelection.passwords ||
    effectiveSelection.cookies ||
    effectiveSelection.history ||
    effectiveSelection.extensions;

  const selectProfile = (profileId: string) => {
    setSelectedProfileId(profileId);
    setResult(null);
    setImportError(null);
  };

  const toggleCategory = (category: BrowserImportCategory) => {
    setSelection((prev) => ({ ...prev, [category]: !prev[category] }));
    setResult(null);
    setImportError(null);
  };

  const runImport = async () => {
    if (!selectedSource || !anySelected || importing) return;
    const lifecycle = lifecycleRef.current;
    const seq = ++lifecycle.importSeq;
    setImporting(true);
    setImportError(null);
    setResult(null);
    try {
      const outcome = await importBrowserData(selectedSource.profileId, effectiveSelection);
      if (!lifecycle.mounted || !lifecycle.open || seq !== lifecycle.importSeq) return;
      setResult(outcome);
      onImportedRef.current?.(outcome);
    } catch (caught) {
      if (!lifecycle.mounted || !lifecycle.open || seq !== lifecycle.importSeq) return;
      setImportError(caught);
    } finally {
      if (lifecycle.mounted && seq === lifecycle.importSeq) {
        setImporting(false);
      }
    }
  };

  return {
    sources,
    selectedProfileId,
    selectedSource,
    effectiveSelection,
    anySelected,
    loading,
    importing,
    sourcesError,
    importError,
    result,
    loadSources,
    selectProfile,
    toggleCategory,
    runImport,
  };
}

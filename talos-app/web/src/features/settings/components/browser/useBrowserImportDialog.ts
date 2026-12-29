import { useCallback, useEffect, useState } from "react";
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
  const [error, setError] = useState<unknown>(null);
  const [result, setResult] = useState<BrowserImportResult | null>(null);

  const loadSources = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const response = await listBrowserImportSources();
      setSources(response.sources);
      setSelectedProfileId((prev) =>
        response.sources.some((s) => s.profileId === prev)
          ? prev
          : (response.sources[0]?.profileId ?? ""),
      );
    } catch (caught) {
      setError(caught);
      setSources([]);
      setSelectedProfileId("");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    setSelection(DEFAULT_SELECTION);
    setResult(null);
    setError(null);
    void loadSources();
  }, [open, loadSources]);

  const selectedSource = sources.find((s) => s.profileId === selectedProfileId) ?? null;
  const anySelected =
    selection.passwords || selection.cookies || selection.history || selection.extensions;

  const selectProfile = (profileId: string) => {
    setSelectedProfileId(profileId);
    setResult(null);
    setError(null);
  };

  const toggleCategory = (category: BrowserImportCategory) => {
    setSelection((prev) => ({ ...prev, [category]: !prev[category] }));
    setResult(null);
    setError(null);
  };

  const runImport = async () => {
    if (!selectedSource || !anySelected || importing) return;
    setImporting(true);
    setError(null);
    setResult(null);
    try {
      const outcome = await importBrowserData(selectedSource.profileId, selection);
      setResult(outcome);
      onImported?.(outcome);
    } catch (caught) {
      setError(caught);
    } finally {
      setImporting(false);
    }
  };

  return {
    sources,
    selectedProfileId,
    selectedSource,
    selection,
    anySelected,
    loading,
    importing,
    error,
    result,
    loadSources,
    selectProfile,
    toggleCategory,
    runImport,
  };
}

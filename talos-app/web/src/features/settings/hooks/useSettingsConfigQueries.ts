import { useEffect } from "react";
import { useQuery } from "@tanstack/react-query";
import { useEnvironmentKey } from "@/features/computers";
import { getDesktopBridge } from "@/shared/api/desktop-client";
import { setDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import {
  getBrowserConfig,
  getGitConfig,
  getWorktreeConfig,
  listWorktreeInventory,
} from "../api";

export function browserConfigQueryKey(environmentKey: string, nodeId?: string) {
  return ["talos", environmentKey, "config", "browser", nodeId ?? "default"] as const;
}

export function gitConfigQueryKey(environmentKey: string, nodeId?: string) {
  return ["talos", environmentKey, "config", "git", nodeId ?? "default"] as const;
}

export function worktreeConfigQueryKey(environmentKey: string, nodeId?: string) {
  return ["talos", environmentKey, "config", "worktree", nodeId ?? "default"] as const;
}

export function worktreeInventoryQueryKey(environmentKey: string, nodeId?: string) {
  return ["talos", environmentKey, "worktrees", "inventory", nodeId ?? "default"] as const;
}

export function useBrowserConfigQuery(nodeId?: string, enabled = true, syncLocalDesktop = false) {
  const environmentKey = useEnvironmentKey();
  const query = useQuery({
    queryKey: browserConfigQueryKey(environmentKey, nodeId),
    queryFn: () => getBrowserConfig(nodeId),
    enabled,
  });

  useEffect(() => {
    if (syncLocalDesktop && query.data?.config && getDesktopBridge()) {
      setDesktopBrowserPreferences(query.data.config);
    }
  }, [syncLocalDesktop, query.data?.config]);

  return query;
}

export function useGitConfigQuery(nodeId?: string, enabled = true) {
  const environmentKey = useEnvironmentKey();
  return useQuery({
    queryKey: gitConfigQueryKey(environmentKey, nodeId),
    queryFn: () => getGitConfig(nodeId),
    enabled,
  });
}

export function useWorktreeConfigQuery(nodeId?: string, enabled = true) {
  const environmentKey = useEnvironmentKey();
  return useQuery({
    queryKey: worktreeConfigQueryKey(environmentKey, nodeId),
    queryFn: () => getWorktreeConfig(nodeId),
    enabled,
  });
}

export function useWorktreeInventoryQuery(nodeId?: string, enabled = true) {
  const environmentKey = useEnvironmentKey();
  return useQuery({
    queryKey: worktreeInventoryQueryKey(environmentKey, nodeId),
    queryFn: () => listWorktreeInventory(nodeId),
    enabled,
  });
}

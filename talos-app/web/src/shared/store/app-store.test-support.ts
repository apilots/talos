import { createJSONStorage } from "zustand/middleware";

import { useAppStore } from "./app-store";

export function installMemoryPersistence(): Map<string, string> {
  const storage = new Map<string, string>();
  useAppStore.persist.setOptions({
    storage: createJSONStorage(() => ({
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => {
        storage.set(key, value);
      },
      removeItem: (key) => {
        storage.delete(key);
      },
    })),
  });
  return storage;
}

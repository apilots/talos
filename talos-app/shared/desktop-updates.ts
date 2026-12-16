export type DesktopUpdate = { version: string; progress: number | null } | null;

export interface DesktopUpdateBridge {
  updates: {
    check(): Promise<DesktopUpdate>;
    install(locale: string): Promise<void>;
    onChange(handler: (update: DesktopUpdate) => void): () => void;
  };
}

export type UpdateChannel = "stable" | "nightly";
export type UpdateSettings = { channel: UpdateChannel; current: string };

export type DesktopUpdate = { version: string; progress: number | null } | null;

export interface DesktopUpdateBridge {
  updates: {
    settings(channel?: UpdateChannel): Promise<UpdateSettings | null>;
    check(): Promise<string | null>;
    install(locale: string): Promise<void>;
    onChange(handler: (update: DesktopUpdate) => void): () => void;
  };
}

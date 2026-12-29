import { useEffect, useState, type ReactNode } from "react";
import { useMutation, type QueryKey, useQueryClient } from "@tanstack/react-query";
import { selectionClasses } from "@/shared/ui/controlStyles";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";

import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { Panel } from "@/shared/ui/Panel";

type SettingsProviderTabOption<TKey extends string> = {
  key: TKey;
  label: string;
};

type SettingsProviderTabsProps<TKey extends string> = {
  providers: Array<SettingsProviderTabOption<TKey>>;
  activeProvider: TKey;
  onChange: (provider: TKey) => void;
  trailing?: ReactNode;
};

export function SettingsProviderTabs<TKey extends string>({
  providers,
  activeProvider,
  onChange,
  trailing,
}: SettingsProviderTabsProps<TKey>) {
  return (
    <div className="mb-5 flex flex-wrap gap-1 rounded-[1rem] border border-border/70 bg-background/40 p-1">
      {providers.map(({ key, label }) => {
        const isActive = activeProvider === key;
        return (
          <button
            className={[
              "flex flex-1 items-center justify-center gap-1.5 rounded-[0.75rem] px-3 py-2 text-sm font-medium transition",
              isActive ? selectionClasses.selected : selectionClasses.idle,
            ].join(" ")}
            key={key}
            onClick={() => onChange(key)}
            type="button"
          >
            {label}
          </button>
        );
      })}
      {trailing}
    </div>
  );
}

type SettingsProviderKeyFieldProps = {
  label: string;
  value: string;
  configured: boolean;
  clearLabel: string;
  onChange: (value: string) => void;
  onClear: () => void;
};

export function SettingsProviderFieldRow({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    <div className="flex items-center gap-4 rounded-[var(--radius-panel)] border border-border/70 bg-background/40 px-4 py-3">
      <span className="w-24 shrink-0 text-sm text-muted">{label}</span>
      {children}
    </div>
  );
}

export function SettingsNativeSelect<TValue extends string>({
  ariaLabel,
  disabled,
  value,
  onChange,
  options,
}: {
  ariaLabel?: string;
  disabled?: boolean;
  value: TValue;
  onChange: (value: TValue) => void;
  options: Array<{ value: TValue; label: string }>;
}) {
  return (
    <select
      aria-label={ariaLabel}
      className="rounded-lg border border-border/70 bg-card px-3 py-1.5 text-sm text-ink focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
      disabled={disabled}
      onChange={(event) => onChange(event.target.value as TValue)}
      value={value}
    >
      {options.map((option) => (
        <option key={option.value} value={option.value}>
          {option.label}
        </option>
      ))}
    </select>
  );
}

export function SettingsProviderKeyField({
  label,
  value,
  configured,
  clearLabel,
  onChange,
  onClear,
}: SettingsProviderKeyFieldProps) {
  return (
    <SettingsProviderFieldRow label={label}>
      <Input
        aria-label={label}
        className="flex-1 text-sm font-mono"
        onChange={(event) => onChange(event.target.value)}
        type="password"
        value={value}
      />
      {configured ? (
        <Button onClick={onClear} type="button" variant="ghost">
          {clearLabel}
        </Button>
      ) : null}
    </SettingsProviderFieldRow>
  );
}

type SettingsConfigSaveFooterProps = {
  dirty: boolean | null;
  pending: boolean;
  error: unknown;
  unsavedLabel: string;
  savingLabel: string;
  saveLabel: string;
  onSave: () => void;
  children?: ReactNode;
};

export function SettingsConfigSaveFooter({
  dirty,
  pending,
  error,
  unsavedLabel,
  savingLabel,
  saveLabel,
  onSave,
  children,
}: SettingsConfigSaveFooterProps) {
  useTranslation("errors");
  return (
    <div className="mt-6 flex items-center justify-between border-t border-border/60 pt-4">
      {error ? <span className="text-sm text-danger">{userVisibleErrorMessage(error, "Request failed.")}</span> : null}
      {!error && dirty ? <span className="text-sm text-muted">{unsavedLabel}</span> : null}
      {!error && !dirty ? <span>{children}</span> : null}
      <Button disabled={pending || !dirty} onClick={onSave} type="button">
        {pending ? savingLabel : saveLabel}
      </Button>
    </div>
  );
}

export function useServerConfigEditor<TConfig, TResponse extends { config: TConfig }>({
  serverConfig,
  queryKey,
  mutationFn,
  onAfterSave,
}: {
  serverConfig: TConfig | undefined;
  queryKey: QueryKey;
  mutationFn: (config: TConfig) => Promise<TResponse>;
  onAfterSave?: (updated: TResponse) => void;
}) {
  const queryClient = useQueryClient();
  const queryKeyId = JSON.stringify(queryKey);
  const [draftState, setDraftState] = useState<{ key: string; value: TConfig } | null>(null);
  const draft = draftState && draftState.key === queryKeyId ? draftState.value : (serverConfig ?? null);
  const setDraft = (next: TConfig | null) =>
    setDraftState(next === null ? null : { key: queryKeyId, value: next });

  const mutation = useMutation({
    mutationFn,
    onSuccess: (updated: TResponse) => {
      queryClient.setQueryData(queryKey, updated);
      setDraftState({ key: queryKeyId, value: updated.config });
      onAfterSave?.(updated);
    },
  });
  const resetMutation = mutation.reset;

  useEffect(() => {
    setDraftState(null);
    resetMutation();
  }, [queryKeyId, resetMutation]);

  const isDirty = draft && serverConfig ? JSON.stringify(draft) !== JSON.stringify(serverConfig) : false;

  return { draft, setDraft, mutation, isDirty };
}

export function SettingsConfigPanelMessage({
  tone,
  children,
}: {
  tone: "error" | "muted";
  children: ReactNode;
}) {
  return (
    <Panel className="rounded-[var(--radius-panel)] border-border/80 bg-card/[0.82] p-5">
      <div className={tone === "error" ? "text-sm text-danger" : "text-sm text-muted"}>{children}</div>
    </Panel>
  );
}

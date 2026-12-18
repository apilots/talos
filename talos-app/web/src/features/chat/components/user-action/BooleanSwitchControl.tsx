import type { UserFormField } from "@talos/sdk-browser";

import { cn } from "@/shared/lib/cn";

export function BooleanSwitchControl({
  field,
  value,
  disabled,
  inputId,
  error,
  errorId,
  onChange,
}: {
  field: UserFormField;
  value: boolean;
  disabled: boolean;
  inputId: string;
  error?: string;
  errorId?: string;
  onChange: (value: boolean) => void;
}) {
  const labelId = `${inputId}-label`;
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between gap-4 rounded-xl border border-border/70 bg-surface/55 px-3.5 py-2.5">
        <div className="min-w-0">
          <span className="block text-sm font-medium text-ink" id={labelId}>
            {field.label}
            {field.required ? <span className="ml-0.5 text-danger">*</span> : null}
          </span>
          {field.description ? (
            <span className="mt-0.5 block text-xs leading-5 text-muted">{field.description}</span>
          ) : null}
        </div>
        <button
          aria-checked={value}
          aria-describedby={errorId}
          aria-labelledby={labelId}
          className={cn(
            "relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border border-transparent transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/35 disabled:cursor-not-allowed disabled:opacity-50",
            value ? "bg-brand" : "bg-border",
          )}
          disabled={disabled}
          id={inputId}
          onClick={() => onChange(!value)}
          role="switch"
          type="button"
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-[18px] rounded-full bg-card shadow-sm transition-transform",
              value ? "translate-x-[22px]" : "translate-x-[3px]",
            )}
          />
        </button>
      </div>
      {error ? (
        <p className="text-xs text-danger" id={errorId} role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}

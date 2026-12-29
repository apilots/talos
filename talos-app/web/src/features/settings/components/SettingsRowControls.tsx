import { useEffect } from "react";
import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";

export function SettingsSwitch({
  ariaLabel,
  checked,
  disabled = false,
  onChange,
}: {
  ariaLabel: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button
      aria-checked={checked}
      aria-label={ariaLabel}
      className={cn(
        "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-brand/35",
        checked ? "border-brand bg-brand" : "border-border bg-secondary",
        disabled ? "cursor-not-allowed opacity-45" : "cursor-pointer",
      )}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      role="switch"
      type="button"
    >
      <span
        className={cn(
          "pointer-events-none block size-3.5 rounded-full transition-transform",
          checked ? "translate-x-[18px] bg-primary-foreground" : "translate-x-0.5 bg-muted",
        )}
      />
    </button>
  );
}

export function SettingsStatusDot({
  label,
  tone = "default",
}: {
  label: string;
  tone?: "default" | "success" | "warning" | "danger";
}) {
  const dotClass =
    tone === "success"
      ? "bg-success"
      : tone === "warning"
        ? "bg-warning"
        : tone === "danger"
          ? "bg-danger"
          : "bg-muted/60";
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted">
      <span className={cn("size-1.5 rounded-full", dotClass)} />
      <span>{label}</span>
    </span>
  );
}

export function SettingsConfirmDialog({
  open,
  title,
  body,
  meta,
  cancelLabel,
  confirmLabel,
  pending = false,
  onCancel,
  onConfirm,
}: {
  open: boolean;
  title: string;
  body: string;
  meta?: string;
  cancelLabel: string;
  confirmLabel: string;
  pending?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !pending) onCancel();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, pending, onCancel]);

  if (!open) return null;
  return (
    <div
      aria-modal="true"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4"
      role="dialog"
    >
      <div className="w-full max-w-md rounded-2xl border border-border bg-card p-5 shadow-xl">
        <h3 className="text-sm font-semibold text-ink">{title}</h3>
        <p className="mt-2 text-xs leading-6 text-muted">{body}</p>
        {meta ? (
          <div className="mt-3 whitespace-pre-wrap break-all rounded-xl border border-border bg-background px-3.5 py-2.5 font-mono text-xs text-ink">
            {meta}
          </div>
        ) : null}
        <div className="mt-5 flex items-center justify-end gap-2">
          <Button className="h-8 px-3 text-xs" disabled={pending} onClick={onCancel} type="button" variant="secondary">
            {cancelLabel}
          </Button>
          <Button className="h-8 px-3 text-xs" disabled={pending} onClick={onConfirm} type="button" variant="danger">
            {confirmLabel}
          </Button>
        </div>
      </div>
    </div>
  );
}

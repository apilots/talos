import type { UserFormOption } from "@talos/sdk-browser";
import { Check } from "lucide-react";
import type { ReactNode } from "react";

import { cn } from "@/shared/lib/cn";

const KEYCAPS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";

interface SelectControlProps {
  options: UserFormOption[];
  disabled: boolean;
  inputId: string;
  errorId?: string;
}

export function SingleSelectControl({
  options,
  selected,
  disabled,
  inputId,
  errorId,
  onChange,
}: SelectControlProps & { selected: string; onChange: (value: string) => void }) {
  if (options.length > 0 && options.length <= 4 && options.every((option) => !option.description)) {
    return (
      <div
        aria-describedby={errorId}
        className="flex flex-wrap gap-1 rounded-xl border border-border bg-surface p-1"
        id={inputId}
        role="radiogroup"
      >
        {options.map((option) => {
          const isSelected = selected === option.id;
          return (
            <button
              aria-checked={isSelected}
              className={cn(
                "flex-1 min-w-[4.5rem] rounded-lg px-3 py-1.5 text-xs font-medium transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-50",
                isSelected ? "bg-card text-ink shadow-sm" : "text-muted hover:text-ink",
              )}
              disabled={disabled}
              key={option.id}
              onClick={() => onChange(option.id)}
              role="radio"
              type="button"
            >
              {option.label}
            </button>
          );
        })}
      </div>
    );
  }

  return (
    <div aria-describedby={errorId} className="space-y-1" id={inputId} role="radiogroup">
      {options.map((option, index) => {
        const isSelected = selected === option.id;
        return (
          <ChoiceOptionRow
            disabled={disabled}
            indicator={
              <span
                aria-hidden="true"
                className={cn(
                  "mt-0.5 inline-flex size-5 shrink-0 items-center justify-center rounded-md border text-xs font-medium transition",
                  isSelected
                    ? "border-brand bg-brand text-background"
                    : "border-border bg-surface text-muted group-hover:border-selectedBorder group-hover:text-ink",
                )}
              >
                {KEYCAPS[index] ?? String(index + 1)}
              </span>
            }
            key={option.id}
            onClick={() => onChange(option.id)}
            option={option}
            role="radio"
            selected={isSelected}
          />
        );
      })}
    </div>
  );
}

export function MultiSelectControl({
  options,
  selected,
  disabled,
  inputId,
  errorId,
  onChange,
}: SelectControlProps & { selected: string[]; onChange: (value: string[]) => void }) {
  const toggle = (id: string, checked: boolean) =>
    onChange(checked ? selected.filter((item) => item !== id) : [...selected, id]);

  if (options.every((option) => !option.description)) {
    return (
      <div aria-describedby={errorId} className="flex flex-wrap gap-2" id={inputId}>
        {options.map((option) => {
          const checked = selected.includes(option.id);
          return (
            <button
              aria-checked={checked}
              className={cn(
                "inline-flex items-center gap-1.5 rounded-full border px-3 py-1.5 text-xs font-medium transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-50",
                checked
                  ? "border-selectedBorder bg-selected text-ink"
                  : "border-border/80 bg-surface/65 text-muted hover:text-ink",
              )}
              disabled={disabled}
              key={option.id}
              onClick={() => toggle(option.id, checked)}
              role="checkbox"
              type="button"
            >
              <span aria-hidden="true" className={cn("inline-flex size-3.5 items-center justify-center", checked ? "text-ink" : "text-muted")}>
                {checked ? <Check size={12} strokeWidth={2.5} /> : "+"}
              </span>
              <span>{option.label}</span>
            </button>
          );
        })}
      </div>
    );
  }

  return (
    <div aria-describedby={errorId} className="space-y-1" id={inputId}>
      {options.map((option) => {
        const checked = selected.includes(option.id);
        return (
          <ChoiceOptionRow
            disabled={disabled}
            indicator={
              <span
                aria-hidden="true"
                className={cn(
                  "mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded border transition",
                  checked
                    ? "border-brand bg-brand text-background"
                    : "border-border bg-surface text-transparent group-hover:border-selectedBorder",
                )}
              >
                <Check size={11} strokeWidth={2.5} />
              </span>
            }
            key={option.id}
            onClick={() => toggle(option.id, checked)}
            option={option}
            role="checkbox"
            selected={checked}
          />
        );
      })}
    </div>
  );
}

function ChoiceOptionRow({
  option,
  selected,
  disabled,
  role,
  indicator,
  onClick,
}: {
  option: UserFormOption;
  selected: boolean;
  disabled: boolean;
  role: "radio" | "checkbox";
  indicator: ReactNode;
  onClick: () => void;
}) {
  return (
    <button
      aria-checked={selected}
      className={cn(
        "group flex w-full items-start gap-2.5 rounded-xl px-2.5 py-2 text-left transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/30 disabled:cursor-not-allowed disabled:opacity-50",
        selected ? "bg-selected" : "hover:bg-hover",
      )}
      disabled={disabled}
      onClick={onClick}
      role={role}
      type="button"
    >
      {indicator}
      <span className="min-w-0 flex-1">
        <span className="block text-sm font-medium leading-tight text-ink">{option.label}</span>
        {option.description ? (
          <span className="mt-0.5 block text-xs leading-5 text-muted">{option.description}</span>
        ) : null}
      </span>
    </button>
  );
}

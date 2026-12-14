import { useId } from "react";
import type { UserFormField } from "@talos/sdk-browser";

import { Input } from "@/shared/ui/Input";
import type { FormDraftValue } from "./formValidation";

interface FormFieldControlProps {
  field: UserFormField;
  value: FormDraftValue;
  disabled: boolean;
  error?: string;
  onChange: (value: FormDraftValue) => void;
}

export function FormFieldControl({
  field,
  value,
  disabled,
  error,
  onChange,
}: FormFieldControlProps) {
  const inputId = useId();
  const errorId = error ? `${inputId}-error` : undefined;

  if (field.kind.type === "boolean") {
    return (
      <div className="space-y-1">
        <label className="flex items-center gap-2 text-sm text-ink" htmlFor={inputId}>
          <input
            aria-describedby={errorId}
            checked={Boolean(value)}
            className="size-4 rounded border-border accent-brand disabled:cursor-not-allowed disabled:opacity-50"
            disabled={disabled}
            id={inputId}
            onChange={(event) => onChange(event.target.checked)}
            type="checkbox"
          />
          <span className="font-medium">
            {field.label}
            {field.required ? <span className="ml-0.5 text-danger">*</span> : null}
          </span>
        </label>
        {field.description ? <p className="text-[12px] text-muted">{field.description}</p> : null}
        {error ? <p className="text-[12px] text-danger" id={errorId} role="alert">{error}</p> : null}
      </div>
    );
  }

  return (
    <div className="space-y-1.5">
      <label className="block text-[13px] font-medium text-ink" htmlFor={inputId}>
        {field.label}
        {field.required ? <span className="ml-0.5 text-danger">*</span> : null}
      </label>
      {field.description ? <p className="text-[12px] text-muted">{field.description}</p> : null}
      {renderKindControl(field, value, disabled, inputId, errorId, onChange)}
      {error ? <p className="text-[12px] text-danger" id={errorId} role="alert">{error}</p> : null}
    </div>
  );
}

function renderKindControl(
  field: UserFormField,
  value: FormDraftValue,
  disabled: boolean,
  inputId: string,
  errorId: string | undefined,
  onChange: (value: FormDraftValue) => void,
) {
  switch (field.kind.type) {
    case "text": {
      const format = field.kind.format;
      const type = format === "email" ? "email" : format === "uri" ? "url" : format === "date" ? "date" : "text";
      const placeholder = format === "dateTime" ? "YYYY-MM-DDTHH:MM:SSZ" : undefined;
      return (
        <Input
          aria-describedby={errorId}
          aria-invalid={Boolean(errorId)}
          disabled={disabled}
          id={inputId}
          maxLength={field.kind.maxLength ?? undefined}
          onChange={(event) => onChange(event.target.value)}
          placeholder={placeholder}
          type={type}
          value={typeof value === "string" ? value : ""}
        />
      );
    }
    case "number": {
      const text = typeof value === "string" ? value : "";
      return (
        <Input
          aria-describedby={errorId}
          aria-invalid={Boolean(errorId)}
          disabled={disabled}
          id={inputId}
          inputMode={field.kind.integer ? "numeric" : "decimal"}
          max={field.kind.maximum ?? undefined}
          min={field.kind.minimum ?? undefined}
          onChange={(event) => onChange(event.target.value)}
          step={field.kind.integer ? "1" : "any"}
          type="number"
          value={text}
        />
      );
    }
    case "singleSelect": {
      const selected = typeof value === "string" ? value : "";
      return (
        <div aria-describedby={errorId} className="space-y-1.5" id={inputId} role="radiogroup">
          {field.kind.options.map((option) => (
            <label
              className="flex cursor-pointer items-start gap-2 rounded-[var(--radius-control)] border border-border/75 px-3 py-2 text-sm transition hover:border-brand/45"
              key={option.id}
            >
              <input
                checked={selected === option.id}
                className="mt-1 accent-brand disabled:cursor-not-allowed"
                disabled={disabled}
                name={inputId}
                onChange={() => onChange(option.id)}
                type="radio"
                value={option.id}
              />
              <span className="min-w-0">
                <span className="block font-medium text-ink">{option.label}</span>
                {option.description ? (
                  <span className="block text-[12px] text-muted">{option.description}</span>
                ) : null}
              </span>
            </label>
          ))}
        </div>
      );
    }
    case "multiSelect": {
      const selected = Array.isArray(value) ? value : [];
      return (
        <div aria-describedby={errorId} className="space-y-1.5" id={inputId}>
          {field.kind.options.map((option) => {
            const checked = selected.includes(option.id);
            return (
              <label
                className="flex cursor-pointer items-start gap-2 rounded-[var(--radius-control)] border border-border/75 px-3 py-2 text-sm transition hover:border-brand/45"
                key={option.id}
              >
                <input
                  checked={checked}
                  className="mt-1 accent-brand disabled:cursor-not-allowed"
                  disabled={disabled}
                  onChange={() =>
                    onChange(
                      checked ? selected.filter((id) => id !== option.id) : [...selected, option.id],
                    )
                  }
                  type="checkbox"
                />
                <span className="min-w-0">
                  <span className="block font-medium text-ink">{option.label}</span>
                  {option.description ? (
                    <span className="block text-[12px] text-muted">{option.description}</span>
                  ) : null}
                </span>
              </label>
            );
          })}
        </div>
      );
    }
    case "boolean":
      return null;
  }
}

import { useId } from "react";
import type { UserFormField } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { Input } from "@/shared/ui/Input";
import { BooleanSwitchControl } from "./BooleanSwitchControl";
import { MultiSelectControl, SingleSelectControl } from "./FormChoiceControls";
import type { FormDraftValue } from "./formValidation";

interface FormFieldControlProps {
  field: UserFormField;
  value: FormDraftValue;
  disabled: boolean;
  hideLabel?: boolean;
  error?: string;
  onChange: (value: FormDraftValue) => void;
}

export function FormFieldControl({
  field,
  value,
  disabled,
  hideLabel = false,
  error,
  onChange,
}: FormFieldControlProps) {
  const inputId = useId();
  const errorId = error ? `${inputId}-error` : undefined;
  const { t } = useTranslation("chat");

  if (field.kind.type === "boolean") {
    return (
      <BooleanSwitchControl
        disabled={disabled}
        error={error}
        errorId={errorId}
        field={field}
        inputId={inputId}
        onChange={onChange}
        value={Boolean(value)}
      />
    );
  }

  const hint = fieldHint(field, value, t);

  return (
    <div className="space-y-1.5">
      {!hideLabel || hint ? (
        <div className="flex items-center justify-between gap-2">
          {!hideLabel ? (
            <label className="text-xs font-medium text-ink" htmlFor={inputId}>
              {field.label}
              {field.required ? <span className="ml-0.5 text-danger">*</span> : null}
            </label>
          ) : (
            <span />
          )}
          {hint ? <span className="text-xs text-muted tabular-nums">{hint}</span> : null}
        </div>
      ) : null}
      {field.description ? <p className="text-xs leading-5 text-muted">{field.description}</p> : null}
      {renderKindControl(field, value, disabled, inputId, errorId, onChange)}
      {error ? (
        <p className="text-xs text-danger" id={errorId} role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}

function fieldHint(
  field: UserFormField,
  value: FormDraftValue,
  t: (key: string, opts?: Record<string, unknown>) => string,
): string | undefined {
  switch (field.kind.type) {
    case "text":
      return field.kind.format && field.kind.format !== "plain" ? field.kind.format : undefined;
    case "number": {
      const parts: string[] = [];
      if (field.kind.integer) parts.push(t("userForm.integerHint"));
      if (field.kind.minimum !== null || field.kind.maximum !== null) {
        parts.push(`${field.kind.minimum ?? "−∞"}–${field.kind.maximum ?? "+∞"}`);
      }
      return parts.length > 0 ? parts.join(" · ") : undefined;
    }
    case "multiSelect": {
      const count = Array.isArray(value) ? value.length : 0;
      if (field.kind.maxItems !== null) {
        return t("userForm.selectedLimit", { count, max: field.kind.maxItems });
      }
      if (field.kind.minItems !== null && count < field.kind.minItems) {
        return t("userForm.minItemsHint", { count: field.kind.minItems });
      }
      return count > 0 ? t("userForm.selectedCount", { count }) : undefined;
    }
    case "singleSelect":
    case "boolean":
      return undefined;
  }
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
      const type =
        format === "email"
          ? "email"
          : format === "uri"
            ? "url"
            : format === "date"
              ? "date"
              : "text";
      return (
        <Input
          aria-describedby={errorId}
          aria-invalid={Boolean(errorId)}
          className="rounded-xl bg-background px-3.5 py-2 text-sm"
          disabled={disabled}
          id={inputId}
          maxLength={field.kind.maxLength ?? undefined}
          onChange={(event) => onChange(event.target.value)}
          placeholder={format === "dateTime" ? "YYYY-MM-DDTHH:MM:SSZ" : undefined}
          type={type}
          value={typeof value === "string" ? value : ""}
        />
      );
    }
    case "number":
      return (
        <Input
          aria-describedby={errorId}
          aria-invalid={Boolean(errorId)}
          className="rounded-xl bg-background px-3.5 py-2 text-sm tabular-nums"
          disabled={disabled}
          id={inputId}
          inputMode={field.kind.integer ? "numeric" : "decimal"}
          max={field.kind.maximum ?? undefined}
          min={field.kind.minimum ?? undefined}
          onChange={(event) => onChange(event.target.value)}
          step={field.kind.integer ? "1" : "any"}
          type="number"
          value={typeof value === "string" ? value : ""}
        />
      );
    case "singleSelect":
      return (
        <SingleSelectControl
          disabled={disabled}
          errorId={errorId}
          inputId={inputId}
          onChange={onChange}
          options={field.kind.options}
          selected={typeof value === "string" ? value : ""}
        />
      );
    case "multiSelect":
      return (
        <MultiSelectControl
          disabled={disabled}
          errorId={errorId}
          inputId={inputId}
          onChange={onChange}
          options={field.kind.options}
          selected={Array.isArray(value) ? value : []}
        />
      );
    case "boolean":
      return null;
  }
}

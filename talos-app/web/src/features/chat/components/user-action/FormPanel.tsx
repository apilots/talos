import { useEffect, useState, type FormEvent } from "react";
import type { UserFormField, UserFormParams, UserFormResponse } from "@talos/sdk-browser";
import { ChevronUp } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { FormFieldControl } from "./FormFieldControl";
import {
  countRequiredProgress,
  initialFormDraft,
  validateAndBuildFormValues,
  type FormDraft,
  type FormDraftValue,
} from "./formValidation";

interface FormPanelProps {
  params: UserFormParams;
  disabled: boolean;
  error?: string;
  onCollapse?: () => void;
  onSubmit: (response: UserFormResponse) => void;
}

export function FormPanel({
  params,
  disabled,
  error,
  onCollapse,
  onSubmit,
}: FormPanelProps) {
  const { t } = useTranslation("chat");
  const [draft, setDraft] = useState<FormDraft>(() => initialFormDraft(params.fields));
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});

  useEffect(() => {
    setDraft(initialFormDraft(params.fields));
    setFieldErrors({});
  }, [params]);

  const updateField = (name: string, value: FormDraftValue) => {
    setDraft((current) => ({ ...current, [name]: value }));
    setFieldErrors((current) => {
      if (!(name in current)) return current;
      const next = { ...current };
      delete next[name];
      return next;
    });
  };

  const submitForm = () => {
    if (disabled) return;
    const result = validateAndBuildFormValues(params.fields, draft, t);
    setFieldErrors(result.errors);
    if (result.values) {
      onSubmit({ type: "submitted", values: result.values });
    }
  };

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    submitForm();
  };

  const isSingleSelectOnly =
    params.fields.length === 1 && params.fields[0].kind.type === "singleSelect";
  const requiredProgress = countRequiredProgress(params.fields, draft);
  const fieldRows = groupFormFields(params.fields);

  return (
    <form
      data-user-action="form"
      noValidate
      onKeyDown={(event) => {
        if (disabled) return;
        if (event.key === "Escape") {
          event.preventDefault();
          onSubmit({ type: "cancelled" });
        } else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
          event.preventDefault();
          submitForm();
        }
      }}
      onSubmit={handleSubmit}
    >
      <header className="flex items-start justify-between gap-3 border-b border-divider/70 px-5 pt-4 pb-3">
        <div className="min-w-0">
          <h3 className="text-[15px] font-semibold leading-snug text-ink">{params.title}</h3>
          {params.description && params.description !== params.title ? (
            <p className="mt-0.5 whitespace-pre-wrap break-words text-xs leading-5 text-muted">
              {params.description}
            </p>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {!isSingleSelectOnly && requiredProgress.total > 0 ? (
            <span className="rounded-full border border-border bg-surface px-2.5 py-0.5 text-xs text-muted tabular-nums">
              {t("userForm.requiredProgress", requiredProgress)}
            </span>
          ) : null}
          {onCollapse ? (
            <button
              aria-label={t("userActionDock.collapse")}
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted transition hover:bg-hover hover:text-ink"
              onClick={onCollapse}
              type="button"
            >
              <span>{t("userActionDock.collapse")}</span>
              <ChevronUp size={13} />
            </button>
          ) : null}
        </div>
      </header>

      <div className="max-h-[min(42vh,24rem)] space-y-3.5 overflow-y-auto px-5 py-4">
        {fieldRows.map((row) =>
          row.length === 2 ? (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2" key={`${row[0].name}:${row[1].name}`}>
              {row.map((field) => (
                <FormFieldControl
                  disabled={disabled}
                  error={fieldErrors[field.name]}
                  field={field}
                  key={field.name}
                  onChange={(value) => updateField(field.name, value)}
                  value={draft[field.name]}
                />
              ))}
            </div>
          ) : (
            <FormFieldControl
              disabled={disabled}
              error={fieldErrors[row[0].name]}
              field={row[0]}
              hideLabel={
                isSingleSelectOnly &&
                row[0].label === params.title &&
                !row[0].description
              }
              key={row[0].name}
              onChange={(value) => updateField(row[0].name, value)}
              value={draft[row[0].name]}
            />
          ),
        )}
      </div>

      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-divider/70 bg-card px-5 py-3">
        {error ? (
          <p className="text-xs text-danger" role="alert">
            {error}
          </p>
        ) : (
          <span />
        )}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <Button
            disabled={disabled}
            onClick={() => onSubmit({ type: "cancelled" })}
            type="button"
            variant="ghost"
          >
            {t("userForm.cancel")}
          </Button>
          <Button disabled={disabled} type="submit" variant="primary">
            {t("userForm.submit")}
          </Button>
        </div>
      </footer>
    </form>
  );
}

function isPairableScalarField(field: UserFormField): boolean {
  return (field.kind.type === "text" || field.kind.type === "number") && !field.description;
}

function groupFormFields(fields: UserFormField[]): UserFormField[][] {
  const rows: UserFormField[][] = [];
  let index = 0;
  while (index < fields.length) {
    const current = fields[index];
    const next = fields[index + 1];
    if (isPairableScalarField(current) && next && isPairableScalarField(next)) {
      rows.push([current, next]);
      index += 2;
      continue;
    }
    rows.push([current]);
    index += 1;
  }
  return rows;
}

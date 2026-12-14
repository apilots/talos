import { useEffect, useState, type FormEvent } from "react";
import type { UserFormParams, UserFormResponse } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { FormFieldControl } from "./FormFieldControl";
import {
  initialFormDraft,
  validateAndBuildFormValues,
  type FormDraft,
  type FormDraftValue,
} from "./formValidation";

interface FormPanelProps {
  params: UserFormParams;
  disabled: boolean;
  error?: string;
  onSubmit: (response: UserFormResponse) => void;
}

export function FormPanel({ params, disabled, error, onSubmit }: FormPanelProps) {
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

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (disabled) return;
    const result = validateAndBuildFormValues(params.fields, draft, t);
    setFieldErrors(result.errors);
    if (result.values) {
      onSubmit({ type: "submitted", values: result.values });
    }
  };

  return (
    <form className="mt-3 space-y-3 border-l-2 border-brand/35 pl-4" data-user-action="form" noValidate onSubmit={handleSubmit}>
      <header>
        <p className="text-sm font-semibold text-ink">{params.title}</p>
        {params.description && params.description !== params.title ? (
          <p className="mt-1 whitespace-pre-wrap break-words text-sm text-muted">
            {params.description}
          </p>
        ) : null}
      </header>
      <div className="space-y-3">
        {params.fields.map((field) => (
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
      <div className="flex flex-wrap gap-2 pt-1">
        <Button disabled={disabled} type="submit" variant="primary">
          {t("userForm.submit")}
        </Button>
        <Button
          disabled={disabled}
          onClick={() => onSubmit({ type: "cancelled" })}
          type="button"
          variant="ghost"
        >
          {t("userForm.cancel")}
        </Button>
      </div>
      {error ? <p className="text-[12px] text-danger">{error}</p> : null}
    </form>
  );
}

import { useId, useState } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { ExternalInteractionScope } from "./ExternalInteractionScope";

export function ExternalFormPanel({ params, disabled, error, onSubmit }: {
  params: AppProtocol.ExternalFormParams;
  disabled: boolean;
  error?: string;
  onSubmit: (response: AppProtocol.ExternalFormResponse) => void;
}) {
  const { t } = useTranslation("chat");
  const id = useId();
  const [invalidField, setInvalidField] = useState<string>();
  return (
    <form aria-label={params.title ?? t("externalInteraction.formTitle")} className="mt-3 space-y-3 border-l-2 border-warning/55 pl-4" data-user-action="external-form"
      onSubmit={event => {
        event.preventDefault();
        if (disabled || !event.currentTarget.reportValidity()) return;
        const data = new FormData(event.currentTarget);
        const entries: Array<[string, AppProtocol.ExternalFormValue]> = [];
        for (const field of params.fields) {
          const value = fieldValue(field, data);
          if (value === null) { setInvalidField(field.title ?? field.name); return; }
          if (value !== undefined) entries.push([field.name, value]);
        }
        setInvalidField(undefined);
        onSubmit({ type: "accept", content: Object.fromEntries(entries) });
      }}>
      <header className="space-y-1">
        <p className="text-xs font-medium text-muted">{t("externalInteraction.formTitle")}</p>
        {params.title ? <h3 className="text-sm font-semibold text-ink">{params.title}</h3> : null}
        <p className="whitespace-pre-wrap break-words text-sm text-ink">{params.message}</p>
        {params.description ? <p className="whitespace-pre-wrap break-words text-xs text-muted">{params.description}</p> : null}
      </header>
      <ExternalInteractionScope scope={params.scope} />
      {params.fields.map(field => <FormField key={field.name} disabled={disabled} field={field} id={`${id}-${field.name}`} />)}
      <div className="flex flex-wrap gap-2">
        <Button disabled={disabled} type="submit">{t("externalInteraction.submit")}</Button>
        <Button disabled={disabled} onClick={() => onSubmit({ type: "decline" })} type="button" variant="secondary">{t("externalInteraction.decline")}</Button>
        <Button disabled={disabled} onClick={() => onSubmit({ type: "cancelled" })} type="button" variant="ghost">{t("externalInteraction.cancel")}</Button>
      </div>
      {invalidField ? <p className="text-xs text-danger" role="alert">{t("externalInteraction.invalidField", { field: invalidField })}</p> : null}
      {error ? <p className="text-xs text-danger" role="alert">{error}</p> : null}
    </form>
  );
}

function choices(kind: Extract<AppProtocol.ExternalFormFieldKind, { type: "string" }>) {
  return kind.oneOf?.filter(choice => kind.enumValues === null || kind.enumValues.includes(choice.value))
    ?? kind.enumValues?.map(value => ({ value, title: null, description: null }));
}

function FormField({ field, id, disabled }: { field: AppProtocol.ExternalFormField; id: string; disabled: boolean }) {
  const { t } = useTranslation("chat");
  const kind = field.kind;
  const label = field.title ?? field.name;
  const stringChoices = kind.type === "string" ? choices(kind) : undefined;
  const selectClasses = "form-control-focus w-full rounded-[var(--radius-control)] border border-border bg-card px-3 py-2 text-sm text-ink";
  let control;
  if (kind.type === "multiSelect") {
    control = <select aria-label={label} className={selectClasses} defaultValue={kind.default ?? []} disabled={disabled} id={id} multiple name={field.name}>
      {kind.options.map(option => <option key={option.value} title={option.description ?? undefined} value={option.value}>{option.title ?? option.value}</option>)}
    </select>;
  } else if (kind.type === "boolean") {
    control = <select className={selectClasses} defaultValue={kind.default === null ? "" : String(kind.default)} disabled={disabled} id={id} name={field.name} required={field.required}>
      <option value="">{t("externalInteraction.choose")}</option><option value="true">{t("externalInteraction.yes")}</option><option value="false">{t("externalInteraction.no")}</option>
    </select>;
  } else if (kind.type === "string" && stringChoices) {
    const options = stringChoices;
    const selected = options.findIndex(option => option.value === kind.default);
    control = <select className={selectClasses} defaultValue={selected < 0 ? "" : String(selected)} disabled={disabled} id={id} name={field.name} required={field.required}>
      <option value="">{t("externalInteraction.choose")}</option>
      {options.map((option, index) => <option key={option.value} title={option.description ?? undefined} value={String(index)}>{option.title ?? option.value}</option>)}
    </select>;
  } else if (kind.type === "string") {
    const type = kind.format === "email" ? "email" : kind.format === "uri" ? "url" : kind.format === "date" ? "date" : "text";
    control = <Input defaultValue={kind.default ?? ""} disabled={disabled} id={id} name={field.name} type={type} />;
  } else if (kind.type === "integer") {
    control = <Input defaultValue={kind.default ?? ""} disabled={disabled} id={id} inputMode="numeric" name={field.name} pattern="-?[0-9]+" required={field.required} type="text" />;
  } else {
    control = <Input defaultValue={kind.default ?? ""} disabled={disabled} id={id} max={kind.maximum ?? undefined} min={kind.minimum ?? undefined} name={field.name} required={field.required} step="any" type="number" />;
  }
  return <div className="space-y-1.5">
    <label className="block text-xs font-medium text-ink" htmlFor={id}>{label}{field.required ? <span className="ml-2 text-muted">{t("externalInteraction.required")}</span> : null}</label>
    {field.description ? <p className="text-xs leading-5 text-muted">{field.description}</p> : null}
    {control}
    {kind.type === "string" && kind.format === "dateTime" ? <p className="text-xs text-muted">{t("externalInteraction.dateTimeHint")}</p> : null}
  </div>;
}

function fieldValue(field: AppProtocol.ExternalFormField, data: FormData): AppProtocol.ExternalFormValue | null | undefined {
  const kind = field.kind;
  if (kind.type === "multiSelect") {
    const values = data.getAll(field.name).filter((value): value is string => typeof value === "string");
    if (!values.length && !field.required && kind.default === null) return undefined;
    if (values.length < (kind.minItems ?? 0) || kind.maxItems !== null && values.length > kind.maxItems) return null;
    return values.length || field.required ? { type: "multiSelect", value: values } : undefined;
  }
  const raw = data.get(field.name);
  if (typeof raw !== "string") return field.required ? null : undefined;
  if (raw === "" && (!field.required || kind.type !== "string" || choices(kind))) return field.required ? null : undefined;
  switch (kind.type) {
    case "string": {
      const options = choices(kind);
      const value = options ? options[Number(raw)]?.value : raw;
      if (value === undefined || Array.from(value).length < (kind.minLength ?? 0) || kind.maxLength !== null && Array.from(value).length > kind.maxLength) return null;
      return { type: "string", value };
    }
    case "boolean": return { type: "boolean", value: raw === "true" };
    case "integer": {
      if (!/^-?[0-9]+$/.test(raw)) return null;
      const value = BigInt(raw);
      if (value < BigInt(kind.minimum ?? "-9223372036854775808") || value > BigInt(kind.maximum ?? "9223372036854775807")) return null;
      return { type: "integer", value: raw };
    }
    case "number": return Number.isFinite(Number(raw)) ? { type: "number", value: Number(raw) } : null;
  }
}

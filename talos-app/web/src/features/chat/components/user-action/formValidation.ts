import type { UserFormField, UserFormTextFormat, UserFormValue } from "@talos/sdk-browser";
import type { TFunction } from "i18next";

export type FormDraftValue = string | string[] | boolean;
export type FormDraft = Record<string, FormDraftValue>;

export function initialFormDraft(fields: UserFormField[]): FormDraft {
  const draft: FormDraft = {};
  for (const field of fields) {
    switch (field.kind.type) {
      case "text":
        draft[field.name] = field.kind.default ?? "";
        break;
      case "singleSelect":
        draft[field.name] = field.kind.default ?? "";
        break;
      case "multiSelect":
        draft[field.name] = field.kind.default ? [...field.kind.default] : [];
        break;
      case "boolean":
        draft[field.name] = field.kind.default ?? false;
        break;
      case "number":
        draft[field.name] = field.kind.default !== null ? String(field.kind.default) : "";
        break;
    }
  }
  return draft;
}

export function validateAndBuildFormValues(
  fields: UserFormField[],
  draft: FormDraft,
  t: TFunction<"chat">,
): { values?: Record<string, UserFormValue>; errors: Record<string, string> } {
  const values: Record<string, UserFormValue> = {};
  const errors: Record<string, string> = {};

  for (const field of fields) {
    const raw = draft[field.name];
    switch (field.kind.type) {
      case "text": {
        const text = typeof raw === "string" ? raw : "";
        if (field.required && !text.trim()) {
          errors[field.name] = t("userForm.requiredField");
          break;
        }
        if (!field.required && text === "") {
          break;
        }
        const length = Array.from(text).length;
        if (field.kind.minLength !== null && length < field.kind.minLength) {
          errors[field.name] = t("userForm.minLength", { count: field.kind.minLength });
          break;
        }
        if (field.kind.maxLength !== null && length > field.kind.maxLength) {
          errors[field.name] = t("userForm.maxLength", { count: field.kind.maxLength });
          break;
        }
        const formatError = textFormatError(field.kind.format, text, t);
        if (formatError) {
          errors[field.name] = formatError;
          break;
        }
        values[field.name] = { type: "text", value: text };
        break;
      }
      case "singleSelect": {
        const optionId = typeof raw === "string" ? raw : "";
        if (!optionId) {
          if (field.required) {
            errors[field.name] = t("userForm.requiredField");
          }
          break;
        }
        values[field.name] = { type: "single", value: optionId };
        break;
      }
      case "multiSelect": {
        const selected = Array.isArray(raw) ? raw : [];
        if (selected.length === 0) {
          if (!field.required) {
            break;
          }
          if (field.kind.minItems === 0) {
            values[field.name] = { type: "multi", value: [] };
            break;
          }
          errors[field.name] = field.kind.minItems !== null
            ? t("userForm.minItems", { count: field.kind.minItems })
            : t("userForm.requiredField");
          break;
        }
        if (field.kind.minItems !== null && selected.length < field.kind.minItems) {
          errors[field.name] = t("userForm.minItems", { count: field.kind.minItems });
          break;
        }
        if (field.kind.maxItems !== null && selected.length > field.kind.maxItems) {
          errors[field.name] = t("userForm.maxItems", { count: field.kind.maxItems });
          break;
        }
        values[field.name] = { type: "multi", value: selected };
        break;
      }
      case "boolean": {
        values[field.name] = { type: "boolean", value: Boolean(raw) };
        break;
      }
      case "number": {
        const text = typeof raw === "string" ? raw.trim() : "";
        if (!text) {
          if (field.required) {
            errors[field.name] = t("userForm.requiredField");
          }
          break;
        }
        const num = Number(text);
        if (!Number.isFinite(num)) {
          errors[field.name] = t("userForm.invalidNumber");
          break;
        }
        if (field.kind.integer && !isSafeIntegerInput(text)) {
          errors[field.name] = t("userForm.invalidInteger");
          break;
        }
        if (field.kind.minimum !== null && num < field.kind.minimum) {
          errors[field.name] = t("userForm.minNumber", { min: field.kind.minimum });
          break;
        }
        if (field.kind.maximum !== null && num > field.kind.maximum) {
          errors[field.name] = t("userForm.maxNumber", { max: field.kind.maximum });
          break;
        }
        values[field.name] = { type: "number", value: num === 0 ? 0 : num };
        break;
      }
    }
  }

  return Object.keys(errors).length > 0 ? { errors } : { values, errors };
}

export function countRequiredProgress(
  fields: UserFormField[],
  draft: FormDraft,
): { filled: number; total: number } {
  let filled = 0;
  let total = 0;
  for (const field of fields) {
    if (!field.required) continue;
    total += 1;
    const raw = draft[field.name];
    switch (field.kind.type) {
      case "text":
      case "singleSelect":
      case "number":
        if (typeof raw === "string" && raw.trim().length > 0) filled += 1;
        break;
      case "multiSelect":
        if (Array.isArray(raw) && (raw.length > 0 || field.kind.minItems === 0)) filled += 1;
        break;
      case "boolean":
        filled += 1;
        break;
    }
  }
  return { filled, total };
}

const MIN_SAFE_INTEGER_BIGINT = BigInt(Number.MIN_SAFE_INTEGER);
const MAX_SAFE_INTEGER_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);

function isSafeIntegerInput(text: string): boolean {
  if (!/^[+-]?\d+$/.test(text)) {
    return false;
  }
  const exact = BigInt(text);
  return exact >= MIN_SAFE_INTEGER_BIGINT && exact <= MAX_SAFE_INTEGER_BIGINT;
}

function isValidCalendarDate(year: number, month: number, day: number): boolean {
  if (month < 1 || month > 12 || day < 1 || day > 31) {
    return false;
  }
  const date = new Date(Date.UTC(year, month - 1, day));
  date.setUTCFullYear(year, month - 1, day);
  return (
    date.getUTCFullYear() === year &&
    date.getUTCMonth() === month - 1 &&
    date.getUTCDate() === day
  );
}

function isValidDateString(value: string): boolean {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return false;
  return isValidCalendarDate(Number(match[1]), Number(match[2]), Number(match[3]));
}

function isValidDateTimeString(value: string): boolean {
  const match =
    /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:[Zz]|([+-])(\d{2}):(\d{2}))$/.exec(
      value,
    );
  if (!match) return false;
  if (!isValidCalendarDate(Number(match[1]), Number(match[2]), Number(match[3]))) {
    return false;
  }
  const hour = Number(match[4]);
  const minute = Number(match[5]);
  const second = Number(match[6]);
  if (hour > 23 || minute > 59 || second > 59) {
    return false;
  }
  if (match[7]) {
    const offsetHour = Number(match[8]);
    const offsetMinute = Number(match[9]);
    if (offsetHour > 23 || offsetMinute > 59) {
      return false;
    }
  }
  return true;
}

function textFormatError(
  format: UserFormTextFormat | null,
  value: string,
  t: TFunction<"chat">,
): string | undefined {
  if (!format || format === "plain" || value === "") {
    return undefined;
  }
  switch (format) {
    case "email":
      return /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value) ? undefined : t("userForm.invalidEmail");
    case "uri":
      return /^[a-zA-Z][a-zA-Z0-9+.-]*:\S+$/.test(value) ? undefined : t("userForm.invalidUri");
    case "date":
      return isValidDateString(value) ? undefined : t("userForm.invalidDate");
    case "dateTime":
      return isValidDateTimeString(value) ? undefined : t("userForm.invalidDateTime");
  }
}

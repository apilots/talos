export function quotaWindowLabel(value: string | null | undefined, locale: string): string | null {
  if (!value) return value ?? null;
  const period = value.trim().match(/^P(?:(\d+)D|T(\d+)H)$/i);
  if (!period) return value;
  return new Intl.NumberFormat(locale, {
    style: "unit",
    unit: period[1] ? "day" : "hour",
    unitDisplay: "long",
  }).format(Number(period[1] ?? period[2]));
}

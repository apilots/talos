const MAX_INSTRUCTIONS_CHARS = 4096;

export function GitInstructionField({
  id,
  label,
  detail,
  placeholder,
  value,
  onChange,
}: {
  id: string;
  label: string;
  detail: string;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <div className="space-y-2.5 py-4">
      <div className="flex items-center justify-between gap-2">
        <div>
          <label className="block text-sm font-medium text-ink" htmlFor={id}>{label}</label>
          <p className="mt-0.5 text-xs text-muted">{detail}</p>
        </div>
        <span className="font-mono text-xs text-muted">
          {value.length} / {MAX_INSTRUCTIONS_CHARS}
        </span>
      </div>
      <textarea
        className="w-full rounded-[10px] border border-border bg-background px-3.5 py-2.5 text-xs leading-5 text-ink focus:outline-none focus:ring-2 focus:ring-brand/25"
        id={id}
        maxLength={MAX_INSTRUCTIONS_CHARS}
        onChange={(event) => onChange(event.target.value)}
        placeholder={placeholder}
        rows={3}
        value={value}
      />
    </div>
  );
}

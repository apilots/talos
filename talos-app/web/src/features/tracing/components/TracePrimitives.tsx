import { Fragment, type ReactNode } from "react";
import { Copy } from "lucide-react";
import { Button } from "@/shared/ui/Button";

export function TraceCopyButton({
  label,
  disabled,
  onClick,
}: {
  label: ReactNode;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <Button
      variant="secondary"
      className="tracing-action"
      disabled={disabled}
      onClick={onClick}
    >
      <Copy aria-hidden="true" size={14} />
      {label}
    </Button>
  );
}

export function TraceIdentifiersDetails({
  title,
  help,
  rows,
}: {
  title: string;
  help?: string;
  rows: ReadonlyArray<readonly [string, string | null | undefined]>;
}) {
  return (
    <details className="tracing-identifiers">
      <summary>{title}</summary>
      {help ? <p className="tracing-field-note">{help}</p> : null}
      <dl className="tracing-timing">
        {rows.map(([label, value]) => (
          <Fragment key={label}>
            <dt>{label}</dt>
            <dd><code>{value ?? "—"}</code></dd>
          </Fragment>
        ))}
      </dl>
    </details>
  );
}

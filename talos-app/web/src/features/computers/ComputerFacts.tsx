import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

type ComputerFact = readonly [label: string, value: ReactNode];

type Props = {
  rows: ComputerFact[];
  className: string;
  rowClassName?: string;
  labelClassName?: string;
  valueClassName?: string;
};

export function ComputerFacts({ rows, className, rowClassName, labelClassName, valueClassName }: Props) {
  const { t } = useTranslation("computers");
  return (
    <dl className={className}>
      {rows.map(([label, value]) => value == null ? null : (
        <div className={rowClassName} key={label}>
          <dt className={labelClassName}>{t(label)}</dt>
          <dd className={valueClassName}>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

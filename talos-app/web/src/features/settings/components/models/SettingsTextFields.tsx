import type { ComponentProps, ReactNode } from "react";
import { Input } from "@/shared/ui/Input";

type TextField = Omit<ComponentProps<typeof Input>, "id" | "onChange" | "value"> & {
  id: string;
  label: ReactNode;
  value: string;
  onEdit: (value: string) => void;
};

export function SettingsTextFields({ fields, className }: { fields: TextField[]; className?: string }) {
  return fields.map(({ id, label, onEdit, ...input }) => (
    <div className={className} key={id}>
      <label className="mb-1.5 block text-sm font-medium text-ink" htmlFor={id}>{label}</label>
      <Input {...input} id={id} onChange={(event) => onEdit(event.target.value)} />
    </div>
  ));
}

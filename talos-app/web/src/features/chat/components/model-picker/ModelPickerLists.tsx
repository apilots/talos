import { Check, ChevronRight, ChevronDown, ChevronLeft } from "lucide-react";
import { useEffect, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import { canResetAgentModel, confirmPermissionMode, type AgentModelControls, type ComposerModelOption } from "../../model-selection";
import styles from "./ModelPicker.module.css";

export interface ModelPickerProvider { id: string; name: string; custom: boolean }

function ListHeader({ title, onBack, children }: { title: string; onBack: () => void; children?: ReactNode }) {
  const { t } = useTranslation("chat");
  return <div className={styles.listHead}><button aria-label={t("modelPicker.back")} className={styles.back} onClick={onBack} type="button"><ChevronLeft aria-hidden size={16} /></button><span className={styles.listTitle}>{title}</span>{children}</div>;
}

function Option({ name, selected, onClick }: { name: string; selected: boolean; onClick: () => void }) {
  return <button aria-pressed={selected} className={`${styles.option}${selected ? ` ${styles.selected}` : ""}`} onClick={onClick} type="button"><span>{name}</span>{selected && <Check aria-hidden size={13} />}</button>;
}

export function ModelPickerModelList({ models, providerName, selectedModel, onBack, onProvider, onSelect }: {
  models: ComposerModelOption[];
  providerName: string;
  selectedModel?: string;
  onBack: () => void;
  onProvider: () => void;
  onSelect: (model: ComposerModelOption) => void;
}) {
  const { t } = useTranslation("chat");
  return <><ListHeader onBack={onBack} title={t("modelPicker.chooseModel")}><button aria-label={t("modelPicker.changeProvider", { provider: providerName })} className={styles.providerSwitch} onClick={onProvider} type="button"><span>{providerName}</span><ChevronDown aria-hidden size={11} /></button></ListHeader><div className={styles.listContent}>{models.map((model) => <Option key={model.id} name={model.name} onClick={() => onSelect(model)} selected={selectedModel === model.id} />)}</div></>;
}

export function ModelPickerProviderList({ providers, selectedProvider, onBack, onSelect }: {
  providers: ModelPickerProvider[];
  selectedProvider?: string;
  onBack: () => void;
  onSelect: (provider: ModelPickerProvider) => void;
}) {
  const { t } = useTranslation("chat");
  const listRef = useRef<HTMLDivElement>(null);
  useEffect(() => { listRef.current?.querySelector<HTMLElement>('[aria-pressed="true"]')?.scrollIntoView?.({ block: "nearest" }); }, []);
  return <><ListHeader onBack={onBack} title={t("modelPicker.chooseProvider")} /><div className={styles.listContent} ref={listRef}>{providers.map((provider, index) => <div key={provider.id}>{provider.custom && !providers[index - 1]?.custom && <div className={styles.optionGroup}>{t("modelPicker.custom")}</div>}<Option name={provider.name} onClick={() => onSelect(provider)} selected={selectedProvider === provider.id} /></div>)}</div></>;
}

export function AgentOptionList({ optionId, onBrowse, onBack, ...controls }: AgentModelControls & {
  optionId?: string;
  onBrowse: (id: string) => void;
  onBack: () => void;
}) {
  const { t } = useTranslation("chat");
  const { selection, options, onChange, defaultSelection } = controls;
  if (!selection) return null;

  type OptionInfo = AgentModelControls["options"][number];
  const selectedValue = (option: OptionInfo) => option.category === "model"
    ? selection.modelRef.id
    : selection.agentOptions && Object.hasOwn(selection.agentOptions, option.id)
      ? selection.agentOptions[option.id] ?? option.current
      : option.current;
  function apply(next: NonNullable<AgentModelControls["selection"]>) {
    for (const option of options) {
      const value = next.agentOptions?.[option.id] ?? option.current;
      if (value === selectedValue(option)) continue;
      const choice = option.choices.find(item => item.value === value);
      if (!confirmPermissionMode(choice?.permissionMode, t)) return false;
    }
    onChange(next);
    return true;
  }
  function select(option: OptionInfo, value: boolean | string) {
    if (!selection || selectedValue(option) === value) return true;
    return apply(option.category === "model" && typeof value === "string"
      ? { ...selection, modelRef: { ...selection.modelRef, id: value }, agentOptions: {} }
      : { ...selection, agentOptions: { ...selection.agentOptions, [option.id]: value } });
  }

  const active = options.find(option => option.id === optionId);
  if (active) return <>
    <ListHeader onBack={onBack} title={active.name} />
    <div className={styles.listContent}>{active.choices.map((choice, index) => {
      const previous = active.choices[index - 1];
      const group = choice.group ?? choice.groupId;
      return <div key={choice.value} title={choice.description ?? undefined}>
        {group && (choice.groupId !== previous?.groupId || choice.group !== previous?.group) && <div className={styles.optionGroup}>{group}</div>}
        <Option name={choice.name} selected={selectedValue(active) === choice.value} onClick={() => { if (select(active, choice.value)) onBack(); }} />
      </div>;
    })}</div>
  </>;

  return <div className={styles.listContent}>{options.map(option => {
    const value = selectedValue(option);
    const toggle = typeof value === "boolean";
    const label = toggle ? t(value ? "modelPicker.on" : "modelPicker.off")
      : option.choices.find(choice => choice.value === value)?.name ?? (value || t("agents:providerDefault"));
    return <button key={option.id} type="button" title={option.description ?? undefined} className={styles.option}
      aria-label={`${option.name} ${label}`} aria-pressed={toggle ? value : undefined} disabled={!toggle && !option.choices.length}
      onClick={() => toggle ? select(option, !value) : onBrowse(option.id)}>
      <span>{option.name}</span><span className="text-right text-muted">{label}</span>
      {!toggle && <ChevronRight aria-hidden size={13} />}
    </button>;
  })}
    {defaultSelection && canResetAgentModel(controls) && (
      <button type="button" className={styles.option} onClick={() => apply(defaultSelection)}>
        {t("agents:useProviderDefault")}
      </button>
    )}
  </div>;
}

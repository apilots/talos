import { useCallback, useRef, useState } from "react";
import { Home, MoreHorizontal, Monitor } from "lucide-react";
import { Link, NavLink, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useLogout } from "@/features/auth";
import { SidebarAccountMenu } from "@/widgets/sidebar/SidebarAccountMenu";
import { useAppStore } from "@/shared/store/app-store";
import { AgentAvatar } from "@/features/agents";
import { DesktopUpdateButton } from "./DesktopUpdateButton";
import { ComputerItem } from "./ComputerItem";
import { ComputerDirectoryError } from "./ComputerDirectoryError";
import { ComputerOverflowMenu } from "./ComputerOverflowMenu";
import { useComputers } from "./hooks";

export function ComputerRail() {
  const { t } = useTranslation("computers");
  const computers = useComputers();
  const remaining = Math.max(0, computers.total - computers.quickNodes.length);
  const more = t("moreComputers", { count: remaining });
  const allLabel = remaining > 0 ? `${t("all")} · ${more}` : t("all");
  const navigate = useNavigate();
  const logout = useLogout();
  const connection = useAppStore((state) => state.connection);
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const close = useCallback(() => { setOpen(false); trigger.current?.focus(); }, []);
  const select = (id: string) => { computers.select(id); void navigate("/"); };
  return <aside aria-label={t("title")} className="relative z-30 flex h-screen flex-col items-center w-14 shrink-0 gap-[7px] border-r border-border/70 bg-surface px-2 py-[15px]">
    <Link to="/" title="Talos" className="mb-1.5 flex size-10 items-center justify-center rounded-xl text-ink hover:bg-hover"><Home size={21} /></Link>
    <NavLink to="/agents" aria-label="Agents" title="Agents · Beta" className="relative flex size-10 items-center justify-center rounded-xl text-muted hover:bg-hover aria-[current=page]:bg-selected">
      <AgentAvatar avatar={{ type: "preset", shape: "frame", color: "ink" }} className="!size-7" />
      <span className="absolute -right-1 -top-1 rounded bg-selected px-1 text-[9px] font-semibold leading-3 text-ink ring-1 ring-surface">Beta</span>
    </NavLink>
    <div aria-hidden="true" className="my-[5px] h-px w-6 shrink-0 bg-border" />
    {computers.quickNodes.map((node) => <ComputerItem key={node.nodeId} node={node} compact selected={node.nodeId === computers.selectedId} local={node.nodeId === computers.localNode?.nodeId} localRuntime={computers.runtime} onSelect={() => select(node.nodeId)} />)}
    {computers.list?.error ? <ComputerDirectoryError compact error={computers.list.error} pending={computers.list.isFetching} onRetry={() => void computers.list.refetch()} /> : null}
    <div className="relative"><button ref={trigger} type="button" aria-label={allLabel} aria-expanded={open} aria-haspopup="dialog" onClick={() => setOpen(!open)} className="relative flex size-10 items-center justify-center rounded-xl text-muted hover:bg-hover"><MoreHorizontal size={21} />{remaining > 0 ? <span aria-hidden="true" className="absolute -right-1 -top-1 rounded bg-selected px-1 text-[10px] leading-4 tabular-nums">+{remaining}</span> : null}</button>
      {open ? <ComputerOverflowMenu selectedId={computers.selectedId} localId={computers.localNode?.nodeId} localRuntime={computers.runtime} onSelect={select} onClose={close} /> : null}
    </div>
    <Link to="/computers" aria-label={t("manage")} title={t("manage")} className="flex size-10 items-center justify-center rounded-xl text-muted hover:bg-hover"><Monitor size={20} /></Link>
    <div className="mt-auto shrink-0">
      {import.meta.env.VITE_TALOS_DESKTOP === "1" && <DesktopUpdateButton />}
      <SidebarAccountMenu compact accountType={connection.accountType} authStatus={connection.authStatus} authUsername={connection.authUsername} onLogout={logout} />
    </div>
  </aside>;
}

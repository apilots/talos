import { Fragment, useId, useState } from "react";
import * as Popover from "@radix-ui/react-popover";
import { Bot, ChevronRight, Folder, GitBranch, Layers, MessagesSquare } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useArtifactCollection } from "@/features/artifacts";
import { AgentAvatar } from "@/features/agents";
import { sideChatWindow, useSideChats, isActiveSubagent, useConnectionKey, useSubagents } from "@/features/chat";
import { sessionCheckoutQuery } from "@/shared/api/session-checkout";
import { useAppStore } from "@/shared/store/app-store";
import { Button } from "@/shared/ui/Button";

const menuRowClass = "flex min-h-10 w-full items-center gap-2 rounded-lg px-2 text-left hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand";

function MenuRowEnd({ count, more, expanded }: { count?: number; more?: boolean; expanded?: boolean }) {
  return <>
    <span aria-hidden="true" className="ml-auto text-xs tabular-nums text-muted">{count}{more && "+"}</span>
    <ChevronRight size={15} aria-hidden="true" className={expanded ? "rotate-90 text-muted" : "text-muted"} />
  </>;
}

const shapes = ["clover", "orbit", "petal", "hex", "arch", "kite"] as const;
const colors = ["blue", "mint", "lilac", "orange", "cyan", "coral"] as const;

export function SubagentAvatar({ id, small }: { id: string; small?: boolean }) {
  const hash = Array.from(id).reduce((value, char) => (value * 31 + char.charCodeAt(0)) >>> 0, 0);
  return <AgentAvatar avatar={{ type: "preset", shape: shapes[hash % shapes.length], color: colors[hash % colors.length] }}
    className={small ? "!size-5" : "!size-6"} />;
}

function SidesSection({ sessionId, nodeId }: { sessionId: string; nodeId: string }) {
  const { t } = useTranslation("chat");
  const [expanded, setExpanded] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const listId = useId();
  const openWindow = useAppStore(state => state.openWorkspaceWindow);
  const sides = useSideChats(sessionId, nodeId, true);
  if (!sides.data) return null;
  const entries = [...new Map(sides.data.pages.flatMap(page => page.data.map(side => [side.sessionId, side] as const))).values()];
  const visible = showAll ? entries : entries.slice(0, 3);
  return <div className="mt-2 border-t border-divider pt-2">
    <button type="button" aria-expanded={expanded} aria-controls={listId}
      onClick={() => { setExpanded(!expanded); setShowAll(false); }}
      className={menuRowClass}>
      <MessagesSquare size={16} aria-hidden="true" />{t("sideChat.list")}
      <MenuRowEnd count={sides.hasNextPage ? undefined : entries.length} expanded={expanded} />
    </button>
    <div id={listId} hidden={!expanded} className="ml-4 border-l border-divider pl-1">
      {expanded && !entries.length && <p className="px-3 py-2 text-xs text-muted">{t("sideChat.empty")}</p>}
      {expanded && visible.map(side => <Popover.Close key={side.sessionId} asChild>
        <button type="button" className="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-left hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand"
          onClick={() => openWindow(sideChatWindow(sessionId, nodeId, side))}>
          <span className="truncate">{side.title}</span>
          {side.status === "running" && <span role="status" aria-label={t("sideChat.running")} className="ml-auto size-1.5 shrink-0 rounded-full bg-brand" />}
        </button>
      </Popover.Close>)}
      {expanded && !showAll && entries.length > 3
        ? <Button variant="ghost" className="text-xs text-muted" onClick={() => setShowAll(true)}>{t("sideChat.all")}</Button>
        : expanded && sides.hasNextPage && <Button variant="ghost" disabled={sides.isFetching}
          onClick={() => void sides.fetchNextPage()}>{t("subagents.more")}</Button>}
    </div>
  </div>;
}

export function SubagentsMenu({ sessionId, project, nodeId }: { sessionId: string; nodeId?: string; project?: string }) {
  const { t } = useTranslation("chat");
  const [open, setOpen] = useState(false);
  const scope = useConnectionKey();
  const openWindow = useAppStore(state => state.openWorkspaceWindow);
  const { agents, query } = useSubagents(sessionId, open);
  const artifacts = useArtifactCollection({ sessionId, nodeId }, "artifacts", open);
  const checkout = useQuery({ ...sessionCheckoutQuery(scope, sessionId), enabled: open });
  const current = checkout.isError ? undefined : checkout.data?.checkout;
  const branch = current && (current.currentBranch?.replace(/^refs\/heads\//, "") ?? t("subagents.detachedHead"));
  const ProjectIcon = current ? GitBranch : Folder;
  const active = agents.filter(isActiveSubagent);
  const avatars = (active.length ? active : agents).slice(0, 3);
  const subagentLabel = <><Bot size={16} aria-hidden="true" />Subagents</>;
  return <Popover.Root open={open} onOpenChange={setOpen}>
    <Popover.Trigger asChild>
      <Button variant="ghost" className="group size-[33px] shrink-0 rounded-full p-0 text-ink enabled:hover:bg-transparent" aria-label={t("subagents.overview")} title={t("subagents.overview")}>
        <svg aria-hidden="true" viewBox="0 0 28 28" fill="none" stroke="currentColor" strokeLinecap="round"
          className="size-7 rounded-full bg-hover transition-colors group-hover:bg-selected group-data-[state=open]:bg-selected">
          <circle cx="9.5" cy="10.5" r="1.75" />
          <circle cx="9.5" cy="17.5" r="1.75" />
          <path d="M14 10.5h6M14 17.5h4" />
        </svg>
      </Button>
    </Popover.Trigger>
    <Popover.Portal>
      <Popover.Content align="end" sideOffset={6} collisionPadding={12} aria-label={t("subagents.overview")}
        className="z-50 max-h-[var(--radix-popover-content-available-height)] w-72 max-w-[calc(100vw-24px)] overflow-y-auto rounded-2xl border border-border bg-card p-2 text-sm text-ink shadow-panel">
        {project || current ? <div className="mx-2 mb-2 border-b border-divider pb-3 pt-1">
          <p className="mb-2 text-xs text-muted">{t("subagents.project")}</p>
          <div className="flex items-start gap-2">
            <ProjectIcon size={15} aria-hidden="true" className="mt-0.5 shrink-0" />
            <div className="min-w-0 select-text [overflow-wrap:anywhere]">
              <p>{[project, branch].filter(Boolean).join(" · ")}</p>
              {current && <p className="mt-1 whitespace-pre-wrap font-mono text-xs text-muted">
                {current.checkoutRoot.split(/(?<=[/\\])/).map((segment, index) =>
                  <Fragment key={index}>{index > 0 && <wbr />}{segment}</Fragment>)}
              </p>}
            </div>
          </div>
        </div> : null}
        {query.isError ? <button type="button" className={menuRowClass} onClick={() => void query.refetch()}>
          {subagentLabel}
          <span className="ml-auto text-xs text-muted" title={t("subagents.error")}>{t("subagents.retry")}</span>
        </button> : <Popover.Close asChild>
          <button type="button" className={menuRowClass} aria-label={t("subagents.open")}
            onClick={() => openWindow({ kind: "subagents", sessionId })}>
            {subagentLabel}
            {avatars.length > 0 && <span aria-hidden="true" className="flex min-w-0 -space-x-1 overflow-hidden">
              {avatars.map(({ subagent }) => <SubagentAvatar key={subagent.sessionId} id={subagent.sessionId} small />)}
            </span>}
            <MenuRowEnd count={query.isSuccess ? agents.length : undefined} more={query.hasNextPage} />
          </button>
        </Popover.Close>}
        {open && nodeId && <SidesSection sessionId={sessionId} nodeId={nodeId} />}
        <div className="mt-2 border-t border-divider pt-2">
          <Popover.Close asChild>
            <button type="button" aria-label={t("files:pageLabel")} onClick={() => openWindow({ kind: "artifacts", sessionId, nodeId })}
              className={menuRowClass}>
              <Layers size={16} aria-hidden />{t("files:pageLabel")}
              <MenuRowEnd count={artifacts.supported && artifacts.query.isSuccess ? artifacts.count : undefined} more={artifacts.supported && artifacts.query.hasNextPage} />
            </button>
          </Popover.Close>
        </div>
      </Popover.Content>
    </Popover.Portal>
  </Popover.Root>;
}

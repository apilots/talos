import { Activity, Bot, Terminal, Wrench, type LucideIcon } from "lucide-react";
import type { AgentActivityScope, AgentActivityTarget, AgentSessionActivityEvent, AgentSessionChild, AgentSessionMessage, AgentSessionTerminal, AgentSessionTool, CancelSessionActivityRequest, PendingUserAction, RespondSessionActivityRequest, UserActionResponse } from "@talos/sdk-core";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useMutation } from "@tanstack/react-query";

import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { actionClasses } from "@/shared/ui/controlStyles";
import { TimelineRailRow } from "./TimelineRailRow";
import { ToolResultRenderer } from "./ToolResultRenderer";
import { MarkdownRenderer } from "./MarkdownRenderer";
import { ExternalContentReference, ManagedContentFile } from "./ActivityRichContent";
import { hasSessionPresentation, SessionActivityPresentation } from "./SessionActivityPresentation";

type CancelAction = (request: Omit<CancelSessionActivityRequest, "sessionId">) => Promise<void>;
type RespondAction = (request: Omit<RespondSessionActivityRequest, "sessionId">) => Promise<void>;
type RenderAction = (action: PendingUserAction, controls: { disabled: boolean; error?: string; onSubmit: (response: UserActionResponse) => void }) => ReactNode;

export function SessionActivityTimeline({ event, error, onRetry, onCancel, onRespond, renderAction }: {
  event: AgentSessionActivityEvent | null | undefined;
  error?: unknown;
  onRetry: () => void;
  onCancel: CancelAction;
  onRespond: RespondAction;
  renderAction: RenderAction;
}) {
  const { t } = useTranslation("chat");
  const activity = event?.activity;
  const readOnly = error != null || activity?.connection === "disconnected";
  const foregroundActive = activity?.connection === "connected" && (activity.foreground === "running" || activity.foreground === "requiresAction");
  const hasEntities = activity && (activity.tools.length + activity.terminals.length + activity.children.length + activity.pendingActions.length > 0
    || foregroundActive || activity.messagesTruncated || hasSessionPresentation(activity.presentation) || activity.messages.length > 0);
  if (error == null && !hasEntities && !activity?.background?.length) return null;

  const generation = event?.cursor.generation ?? 0;
  return (
    <section aria-label={t("sessionActivity.title")} className="space-y-3 border-t border-border/60 py-3">
      <h2 className="flex items-center gap-2 text-xs font-medium text-muted">
        <Activity aria-hidden="true" size={13} />
        {t("sessionActivity.title")}
      </h2>
      {activity?.connection === "disconnected" ? <p className="text-xs text-warning" role="status">{t("sessionActivity.disconnected")}</p> : null}
      {error != null ? (
        <div className="flex items-start justify-between gap-3 text-sm text-danger" role="alert">
          <p>{userVisibleErrorMessage(error, t("sessionActivity.readFailed"))}</p>
          <button className={cn("rounded px-2 py-1 text-xs focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand", actionClasses.ghost)} onClick={onRetry} type="button">
            {t("sessionActivity.retry")}
          </button>
        </div>
      ) : null}
      {activity ? (
        <>
          {foregroundActive ? <ActivityRow key={`${generation}:foreground`} active cancellable={!readOnly}
            generation={generation} icon={Activity} name={t("sessionActivity.foreground")}
            onCancel={onCancel} status={t(`sessionActivity.status.${activity.foreground}`)} target={{ type: "foreground" }} /> : null}
          {activity.pendingActions.map(action => (
            <ActivityAction key={`${generation}:action:${action.actionId}`} action={action} nativeChildren={activity.children} disabled={readOnly} generation={generation} onRespond={onRespond} renderAction={renderAction} />
          ))}
          <SessionActivityPresentation presentation={activity.presentation} />
          {activity.messagesTruncated ? <p className="text-xs text-muted">{t("sessionActivity.messagesTruncated")}</p> : null}
          {activity.messages.length ? <details>
            <summary className="w-fit cursor-pointer rounded py-1 text-xs text-muted focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("sessionActivity.externalMessages")}</summary>
            <div className="space-y-3 py-2">{activity.messages.map(message => <ActivityMessage key={message.messageId} message={message} />)}</div>
          </details> : null}
          <p className="text-xs text-muted">{t(activity.background === null
            ? "sessionActivity.backgroundUnknown"
            : activity.background.length > 0 ? "sessionActivity.backgroundRunning" : "sessionActivity.backgroundIdle")}</p>
          {activity.tools.map(tool => <ToolActivity key={`${generation}:tool:${tool.toolCallId}`} tool={tool} generation={generation} onCancel={onCancel} scope={{ type: "root" }} stale={readOnly} />)}
          {activity.terminals.map(terminal => <TerminalActivity key={`${generation}:terminal:${terminal.terminalId}`} terminal={terminal} generation={generation} onCancel={onCancel} scope={{ type: "root" }} stale={readOnly} />)}
          {activity.children.filter(child => child.parentSessionId === null).map(child => <ChildActivity key={`${generation}:child:${child.sessionId}`} child={child} descendants={activity.children} generation={generation} onCancel={onCancel} stale={readOnly} />)}
          {activity.background?.filter(work => work.type === "other").map((work, index) => (
            <TimelineRailRow key={`${work.kind}:${index}`} icon={Activity}>
              <p className="py-1 text-sm text-muted">{work.kind}</p>
            </TimelineRailRow>
          ))}
        </>
      ) : null}
    </section>
  );
}

interface ActivityEntityProps {
  generation: number;
  onCancel: CancelAction;
  scope: AgentActivityScope;
  stale: boolean;
}

function ToolActivity({ tool, generation, onCancel, scope, stale }: ActivityEntityProps & { tool: AgentSessionTool }) {
  const { t } = useTranslation("chat");
  return <ActivityRow active={!["completed", "failed", "cancelled"].includes(tool.status)}
    cancellable={tool.cancellable && !stale} generation={generation} icon={Wrench} name={tool.title ?? tool.toolCallId}
    onCancel={onCancel} status={t(`sessionActivity.status.${tool.status}`)} target={{ type: "toolCall", toolCallId: tool.toolCallId, scope }}>
    {tool.arguments !== null || tool.result !== null || tool.references.length || tool.locations.length ? <ToolDetails tool={tool} /> : null}
  </ActivityRow>;
}

function TerminalActivity({ terminal, generation, onCancel, scope, stale }: ActivityEntityProps & { terminal: AgentSessionTerminal }) {
  const { t } = useTranslation("chat");
  return <ActivityRow active={terminal.exitStatus === null} cancellable={terminal.cancellable && !stale}
    generation={generation} icon={Terminal} name={terminal.command ?? t("sessionActivity.terminal", { id: terminal.terminalId })}
    onCancel={onCancel} status={t(terminal.exitStatus === null ? "sessionActivity.status.running" : "sessionActivity.status.exited")}
    target={{ type: "terminal", terminalId: terminal.terminalId, scope }}>
    <TerminalDetails terminal={terminal} />
  </ActivityRow>;
}

function ChildActivity({ child, descendants, generation, onCancel, stale }: Omit<ActivityEntityProps, "scope"> & { child: AgentSessionChild; descendants: AgentSessionChild[] }) {
  const { t } = useTranslation("chat");
  const scope: AgentActivityScope = { type: "child", sessionId: child.sessionId };
  return <ActivityRow active={child.foreground !== "idle"}
    cancellable={child.cancellable && !stale} generation={generation} icon={Bot}
    name={child.title ?? t("sessionActivity.child", { id: child.sessionId })} onCancel={onCancel}
    status={t(child.backgroundRunning === true ? "sessionActivity.backgroundRunning" : `sessionActivity.status.${child.foreground}`)}
    target={{ type: "child", sessionId: child.sessionId }}>
    <details className="text-xs text-muted">
      <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("sessionActivity.childDetails")}</summary>
      <div className="space-y-3 border-l border-border/60 py-2 pl-3">
        <p className="break-all font-mono text-xs">{child.sessionId}</p>
        <SessionActivityPresentation presentation={child.presentation} />
        {child.messagesTruncated ? <p className="text-xs text-muted">{t("sessionActivity.messagesTruncated")}</p> : null}
        {child.messages.map(message => <ActivityMessage key={message.messageId} message={message} />)}
        {child.tools.map(tool => <ToolActivity key={tool.toolCallId} tool={tool} generation={generation} onCancel={onCancel} scope={scope} stale={stale} />)}
        {child.terminals.map(terminal => <TerminalActivity key={terminal.terminalId} terminal={terminal} generation={generation} onCancel={onCancel} scope={scope} stale={stale} />)}
        {descendants.filter(descendant => descendant.parentSessionId === child.sessionId).map(descendant => <ChildActivity key={descendant.sessionId} child={descendant} descendants={descendants} generation={generation} onCancel={onCancel} stale={stale} />)}
      </div>
    </details>
  </ActivityRow>;
}

function ActivityMessage({ message }: { message: AgentSessionMessage }) {
  const { t } = useTranslation("chat");
  return <article className="space-y-1">
    {message.truncated ? <p className="text-xs text-muted">{t("sessionActivity.messageTruncated")}</p> : null}
    <p className="text-xs font-medium text-muted">{t(`sessionActivity.messageKind.${message.kind}`)}</p>
    {message.blocks.map((block, index) => {
      if (block.type === "attachment" || block.type === "resourceReference") {
        return <div className="space-y-1" key={index}>
          {block.data.role !== message.kind ? <p className="text-xs font-medium text-muted">{t(`sessionActivity.messageKind.${block.data.role}`)}</p> : null}
          {block.type === "attachment" ? <ManagedContentFile fileId={block.data.fileId} mimeType={block.data.mimeType} label={block.data.label} />
            : <ExternalContentReference uri={block.data.uri} title={block.data.title} mimeType={block.data.mimeType} />}
        </div>;
      }
      const text = block.type === "userContent" ? block.data.type === "text" ? block.data.text : undefined
        : block.type === "assistantText" || block.type === "reasoning" ? block.data.text : undefined;
      return text !== undefined
        ? <MarkdownRenderer key={index} className="prose prose-sm max-w-none text-ink" interactiveCodeReferences={false} text={text} />
        : <p key={index} className="text-xs text-warning">{t("externalInteraction.unsupportedContent")}</p>;
    })}
  </article>;
}

function ActivityAction({ action, nativeChildren, disabled, generation, onRespond, renderAction }: { action: PendingUserAction; nativeChildren: AgentSessionChild[]; disabled: boolean; generation: number; onRespond: RespondAction; renderAction: RenderAction }) {
  const { t } = useTranslation("chat");
  const response = useMutation({ mutationFn: onRespond });
  const scope = action.externalScope ?? (action.params.type === "externalPermission" || action.params.type === "externalForm" || action.params.type === "externalUrl" ? action.params.params.scope : undefined);
  const nativeChild = scope?.type === "session" ? nativeChildren.find(child => child.sessionId === scope.sessionId) : undefined;
  return (
    <div data-session-action-id={action.actionId}>
      {nativeChild ? <p className="text-xs font-medium text-muted">{nativeChild.title ?? t("sessionActivity.child", { id: nativeChild.sessionId })}</p> : null}
      {renderAction(action, { disabled: disabled || response.isPending || response.isSuccess,
        error: response.isError ? userVisibleErrorMessage(response.error, t("externalInteraction.responseFailed")) : undefined,
        onSubmit: answer => response.mutate({ generation, actionId: action.actionId, response: answer }) })}
      {response.isSuccess ? <p className="mt-2 text-xs text-muted" role="status">{t("externalInteraction.responseSubmitted")}</p> : null}
    </div>
  );
}

function ActivityRow({ onCancel, generation, target, name, status, active, cancellable, icon, children }: {
  onCancel: CancelAction;
  generation: number;
  target: AgentActivityTarget;
  name: string;
  status: string;
  active: boolean;
  cancellable: boolean;
  icon: LucideIcon;
  children?: ReactNode;
}) {
  const { t } = useTranslation("chat");
  const cancellation = useMutation({ mutationFn: onCancel });
  const requested = cancellation.isSuccess && active;
  return (
    <TimelineRailRow icon={icon}>
      <div aria-label={name} role="group">
        <div className="flex min-w-0 items-center justify-between gap-3 py-1 text-[13px]">
          <span className="min-w-0 break-words text-ink">{name}</span>
          <div className="flex shrink-0 items-center gap-2">
            <span className="text-xs text-muted">{status}</span>
            {active && cancellable ? (
              <button aria-label={t("sessionActivity.stopNamed", { name })}
                aria-busy={cancellation.isPending}
                className={cn("rounded px-2 py-1 text-xs focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand", actionClasses.ghost)}
                disabled={cancellation.isPending || requested}
                onClick={() => cancellation.mutate({ generation, target })} type="button">
                {t(cancellation.isPending ? "sessionActivity.sending" : requested ? "sessionActivity.requested" : "sessionActivity.stop")}
              </button>
            ) : null}
          </div>
        </div>
        {active && (cancellation.isPending || requested) ? <p className={cancellable ? "sr-only" : "text-xs text-muted"} role="status">{t(cancellation.isPending ? "sessionActivity.sending" : "sessionActivity.requested")}</p> : null}
        {cancellation.isError && active ? <p className="py-1 text-xs text-danger" role="alert">{userVisibleErrorMessage(cancellation.error, t("sessionActivity.cancelFailed"))}</p> : null}
        {children}
      </div>
    </TimelineRailRow>
  );
}

function TerminalDetails({ terminal }: { terminal: AgentSessionTerminal }) {
  const { t } = useTranslation("chat");
  const output = new TextDecoder().decode(Uint8Array.from(terminal.output));
  return (
    <details className="group/terminal text-xs text-muted">
      <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("sessionActivity.output")}</summary>
      <div className="space-y-2 py-2">
        <div className="flex flex-wrap gap-x-3 gap-y-1 break-all">
          <span>{t("sessionActivity.terminal", { id: terminal.terminalId })}</span>
          {terminal.cwd ? <span>{terminal.cwd}</span> : null}
          {terminal.size ? <span>{t("sessionActivity.size", terminal.size)}</span> : null}
          {terminal.exitStatus?.exitCode !== null && terminal.exitStatus?.exitCode !== undefined ? <span>{t("sessionActivity.exitCode", { code: terminal.exitStatus.exitCode })}</span> : null}
          {terminal.exitStatus?.signal ? <span>{t("sessionActivity.signal", { signal: terminal.exitStatus.signal })}</span> : null}
        </div>
        {terminal.outputTruncated ? <p>{t("sessionActivity.truncated")}</p> : null}
        <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-md bg-hover px-3 py-2 font-mono text-xs leading-5 text-ink">{output}</pre>
      </div>
    </details>
  );
}

function ToolDetails({ tool }: { tool: AgentSessionTool }) {
  const { t } = useTranslation("chat");
  const status = {
    pending: "queued", running: "running", paused: "waiting_dynamic_input",
    completed: "done", failed: "error", cancelled: "cancelled",
  } as const;
  return (
    <details className="text-xs text-muted">
      <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("timelineToolDetails")}</summary>
      <div className="space-y-2 py-2">
        {tool.references.map((reference, index) => <p key={index}>{t(reference.type === "terminal" ? "sessionActivity.terminal" : "sessionActivity.child", { id: reference.type === "terminal" ? reference.terminalId : reference.sessionId })}</p>)}
        {tool.locations.map((location, index) => <p className="break-all font-mono" key={index}>{location.path}{location.line === null ? "" : `:${location.line}`}</p>)}
        {tool.arguments !== null ? <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-md bg-hover px-3 py-2 font-mono text-xs text-ink">{JSON.stringify(tool.arguments, null, 2)}</pre> : null}
        {tool.result ? <ToolResultRenderer compact contentItems={tool.result.content} live={tool.status === "running"} progress={[]} status={status[tool.status]} /> : null}
      </div>
    </details>
  );
}

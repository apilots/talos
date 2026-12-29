import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";

import type { ChatRenderBlock } from "@/shared/types/ui";
import { Badge } from "@/shared/ui/Badge";
import { CopyableBlock } from "./CopyableBlock";
import { MessageTimelineBlock } from "./MessageTimelineBlock";
import { SystemNotice } from "./SystemNotice";
import { StatusMessageBlock } from "./StatusMessageBlock";
import { TextMessageBlock } from "./TextMessageBlock";
import { SteeringHeader, useSteeringFeedback } from "./SteeringHeader";
import { ToolCallBlock } from "./ToolCallBlock";

interface MessageListProps {
  blocks: ChatRenderBlock[];
  emptyTitle: string;
  emptyDetail: string;
  actions?: ReactNode;
  renderTurnActions?: (turnId: string, standalone: boolean) => ReactNode;
  liveUpdatesPaused?: boolean;
  presentation?: "standard" | "agent";
}

export function MessageList({
  blocks,
  emptyTitle,
  emptyDetail,
  actions,
  renderTurnActions,
  liveUpdatesPaused,
  presentation = "standard",
}: MessageListProps) {
  const { t } = useTranslation("chat");
  const { announce, feedback } = useSteeringFeedback();
  const copyBlockLabel = t("copyBlock");
  const copiedBlockLabel = t("copiedBlock");
  const helpfulLabel = t("helpful");
  const notHelpfulLabel = t("notHelpful");
  const lastUserIndex = blocks.reduce((last, block, index) => block.kind === "user" && !block.steering ? index : last, -1);
  const lastBlock = blocks.at(-1);
  const showingWaitStatus = lastBlock?.kind === "status" && lastBlock.variant === "thinking";

  if (blocks.length === 0 && !feedback) {
    return (
      <div className="flex min-h-[15rem] flex-col items-center justify-center gap-4 px-8 py-8 text-center">
        <Badge className="text-brand" tone="success">
          {t("newThread")}
        </Badge>
        <div className="max-w-xl space-y-3">
          <h1 className="font-display text-[30px] font-semibold tracking-[-0.05em]">{emptyTitle}</h1>
          <p className="text-sm leading-6 text-muted">{emptyDetail}</p>
        </div>
        {actions ? <div className="flex flex-wrap items-center justify-center gap-3">{actions}</div> : null}
      </div>
    );
  }

  return (
    <div className="space-y-5 md:space-y-6">
      {feedback}
      {blocks.map((block, index) => {
        if (block.kind === "notice") return <SystemNotice key={block.id} notice={block.notice} occurredAt={block.occurredAt} />;
        if (block.kind === "timeline") {
          const turnId = block.completedTurnId;
          return (
            <MessageTimelineBlock
              block={block}
              copiedLabel={copiedBlockLabel}
              copyLabel={copyBlockLabel}
              helpfulLabel={helpfulLabel}
              key={block.id}
              liveUpdatesPaused={liveUpdatesPaused}
              notHelpfulLabel={notHelpfulLabel}
              presentation={presentation}
              renderResponseActions={turnId && renderTurnActions ? (standalone) => renderTurnActions(turnId, standalone) : undefined}
              showWaitingIndicator={index >= lastUserIndex && !showingWaitStatus}
            />
          );
        }
        if (block.kind === "user") {
          const rowKey = block.rowKey ?? block.id;
          return (
            <div data-history-anchor={rowKey} key={rowKey} className="scroll-mt-6">
            {block.steering && block.turnId && block.messageId ? (
              <SteeringHeader {...block.steering} turnId={block.turnId} messageId={block.messageId}
                label={block.text || block.fileIds.join(", ")} announce={announce} />
            ) : null}
            <TextMessageBlock
              activationMode={block.activationMode}
              automationOrigin={block.automationOrigin}
              createdAt={block.createdAt}
              fileIds={block.fileIds}
              kind={block.kind}
              messageId={block.id}
              text={block.text}
            />
            </div>
          );
        }
        const copyText = blockToMarkdown(block);
        if (block.kind === "tool") {
          if (presentation === "agent") return null;
          return (
            <CopyableBlock copyLabel={copyBlockLabel} copyText={copyText} copiedLabel={copiedBlockLabel} key={block.id}>
              <ToolCallBlock
                argumentsValue={block.arguments}
                callId={block.callId}
                contentItems={block.contentItems}
                output={block.output}
                progress={block.progress.map((entry) => ({ kind: entry.kind, message: entry.message }))}
                prompt={block.prompt}
                status={block.status}
                timingMs={block.timingMs}
                toolName={block.toolName}
              />
            </CopyableBlock>
          );
        }

        if (block.kind === "thinking" && presentation === "agent") {
          return null;
        }

        if (block.kind === "status") {
          if (presentation === "agent" && block.variant === "thinking") {
            return (
              <StatusMessageBlock
                detail={block.detail}
                key={block.id}
                presentation={presentation}
                title={block.title}
                variant={block.variant}
              />
            );
          }
          return (
            <CopyableBlock copyLabel={copyBlockLabel} copyText={copyText} copiedLabel={copiedBlockLabel} key={block.id}>
              <StatusMessageBlock
                detail={block.detail}
                presentation={presentation}
                title={block.title}
                variant={block.variant}
              />
            </CopyableBlock>
          );
        }

        return (
          <CopyableBlock
            copiedLabel={copiedBlockLabel}
            copyLabel={copyBlockLabel}
            copyText={copyText}
            helpfulLabel={helpfulLabel}
            key={block.id}
            notHelpfulLabel={notHelpfulLabel}
            responseActionInset={block.kind === "assistant"}
            variant={block.kind === "assistant" ? "response" : "hover"}
          >
            <TextMessageBlock
              kind={block.kind}
              text={block.text}
            />
          </CopyableBlock>
        );
      })}
    </div>
  );
}

function blockToMarkdown(block: Exclude<ChatRenderBlock, { kind: "timeline" | "user" | "notice" }>) {
  switch (block.kind) {
    case "assistant":
    case "thinking":
    case "system":
      return block.text;
    case "status":
      return [`**${block.title}**`, block.detail].filter(Boolean).join("\n\n");
    case "tool":
      return toolBlockToMarkdown(block);
  }
}

function toolBlockToMarkdown(block: Extract<ChatRenderBlock, { kind: "tool" }>) {
  const sections = [
    `### Tool: ${block.toolName}`,
    `- Call ID: \`${block.callId}\``,
    `- Status: \`${block.status}\``,
  ];

  if (block.timingMs) {
    sections.push(`- Duration: ${block.timingMs}ms`);
  }

  sections.push("#### Arguments", fencedMarkdown(JSON.stringify(block.arguments, null, 2), "json"));

  if (block.prompt) {
    sections.push("#### Dynamic Tool Prompt", block.prompt);
  }

  if (block.progress.length > 0) {
    sections.push(
      "#### Progress",
      block.progress.map((entry) => `- **${entry.kind}**: ${entry.message}`).join("\n"),
    );
  }

  if (block.output) {
    sections.push("#### Output", fencedMarkdown(block.output));
  }

  return sections.join("\n\n");
}

function fencedMarkdown(content: string, language = "") {
  const longestFence = Math.max(3, ...Array.from(content.matchAll(/`+/g), (match) => match[0].length + 1));
  const fence = "`".repeat(longestFence);
  return `${fence}${language}\n${content}\n${fence}`;
}

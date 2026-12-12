import { createElement } from "react";

import type { ChatRenderBlock } from "@/shared/types/ui";
import { MessageList } from "../MessageList";

interface TimelineViewProps {
  blocks: Extract<ChatRenderBlock, { kind: "timeline" }>[];
  emptyTitle: string;
  emptyDetail: string;
}

export function timelineView(blocks: TimelineViewProps["blocks"]) {
  return createElement<TimelineViewProps>(MessageList, { blocks, emptyTitle: "", emptyDetail: "" });
}

export function singleTimelineView(id: string, live: boolean, items: TimelineViewProps["blocks"][number]["items"]) {
  return timelineView([{ id, kind: "timeline", live, items }]);
}

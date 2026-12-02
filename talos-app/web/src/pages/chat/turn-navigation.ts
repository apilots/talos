import type { ChatRenderBlock } from "@/shared/types/ui";

export interface ChatTurnNavigationEntry {
  id: string;
  anchor: string;
  question: string;
  answer: string;
}

/** One marker per logical Turn, including Turns with multiple user inputs. */
export function turnNavigationEntries(blocks: ChatRenderBlock[]): ChatTurnNavigationEntry[] {
  const turns: ChatTurnNavigationEntry[] = [];
  const byId = new Map<string, ChatTurnNavigationEntry>();
  let current: ChatTurnNavigationEntry | undefined;
  for (const block of blocks) {
    if (block.kind === "user") {
      const id = block.turnId ?? block.id;
      current = byId.get(id);
      if (!current) {
        current = { id, anchor: block.id, question: block.text.slice(0, 180), answer: "" };
        byId.set(id, current);
        turns.push(current);
      }
    } else if (current && block.kind === "timeline") {
      for (const item of block.items) {
        if (item.kind === "assistant_text" && item.phase === "final_answer" && current.answer.length < 240) {
          current.answer = (current.answer + item.text).slice(0, 240);
        }
      }
    }
  }
  return turns;
}

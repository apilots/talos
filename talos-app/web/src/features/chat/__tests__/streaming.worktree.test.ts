import { expect, it } from "vitest";
import { buildBlocksFromHistorySnapshot } from "../stream-events";
import { historyTextItem, sessionHistory } from "./streaming-fixtures";
import { buildSessionInputHistory } from "../session-input-history";

it("keeps the original user input as the only bubble on a worktree continuation", () => {
  const history = sessionHistory([
    historyTextItem("input", "user_input", "input", "Host continuation"),
    historyTextItem("final", "assistant_text", "final_answer", "Completed in checkout B"),
  ]);
  const turn = history.data[0];
  turn.identity.turnId = "turn_switch_123";
  const input = turn.result.result.messages[0];
  input.messageId = "msg_switch_123";
  input.turnId = turn.identity.turnId;
  const built = buildBlocksFromHistorySnapshot(history);
  expect(buildSessionInputHistory(history, undefined).committed).toHaveLength(0);
  expect(built.inputItems).toHaveLength(0);
  expect(JSON.stringify(built.blocks)).toContain("Completed in checkout B");
  expect(JSON.stringify(built.blocks)).not.toContain("Host continuation");
});

import { expect, it } from "vitest";
import { turnNavigationEntries } from "./turn-navigation";

it("groups follow-up inputs into their logical Turn and previews only final answers", () => {
  expect(turnNavigationEntries([
    { id: "question", kind: "user", turnId: "turn-a", text: "Question", fileIds: [] },
    { id: "follow-up", kind: "user", turnId: "turn-a", text: "More detail", fileIds: [] },
    { id: "answer", kind: "timeline", items: [
      { itemId: "comment", kind: "assistant_text", phase: "commentary", status: "completed", text: "Working", startedAtMs: 0 },
      { itemId: "final", kind: "assistant_text", phase: "final_answer", status: "completed", text: "Answer", startedAtMs: 0 },
    ] },
  ])).toEqual([{ id: "turn-a", anchor: "question", question: "Question", answer: "Answer" }]);
});

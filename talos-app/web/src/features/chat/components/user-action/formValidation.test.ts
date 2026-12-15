import type { UserFormField } from "@talos/sdk-browser";
import i18n from "i18next";
import { describe, expect, it } from "vitest";

import "@/shared/i18n/setup";
import { countRequiredProgress, validateAndBuildFormValues } from "./formValidation";

const EDGE_FIELDS: UserFormField[] = [
  {
    name: "tags",
    label: "Tags",
    description: null,
    required: true,
    kind: {
      type: "multiSelect",
      options: [{ id: "alpha", label: "Alpha", description: null }],
      minItems: 0,
      maxItems: 0,
      default: null,
    },
  },
  {
    name: "count",
    label: "Count",
    description: null,
    required: true,
    kind: { type: "number", integer: true, minimum: null, maximum: null, default: null },
  },
  {
    name: "startDate",
    label: "Start Date",
    description: null,
    required: true,
    kind: { type: "text", minLength: null, maxLength: null, format: "date", default: null },
  },
  {
    name: "cutover",
    label: "Cutover",
    description: null,
    required: true,
    kind: {
      type: "text",
      minLength: null,
      maxLength: null,
      format: "dateTime",
      default: null,
    },
  },
];

describe("formValidation", () => {
  const t = i18n.getFixedT("en", "chat");

  it("allows required multiSelect with minItems=0", () => {
    const result = validateAndBuildFormValues(
      EDGE_FIELDS,
      {
        tags: [],
        count: "9007199254740991",
        startDate: "2024-02-29",
        cutover: "2024-02-29T10:00:00Z",
      },
      t,
    );
    expect(result.errors).toEqual({});
    expect(result.values).toEqual({
      tags: { type: "multi", value: [] },
      count: { type: "number", value: 9007199254740991 },
      startDate: { type: "text", value: "2024-02-29" },
      cutover: { type: "text", value: "2024-02-29T10:00:00Z" },
    });
    expect(countRequiredProgress(EDGE_FIELDS, { tags: [] })).toEqual({ filled: 1, total: 4 });
  });

  it("rejects integers outside safe exact IEEE-754 range and non-calendar dates/times", () => {
    for (const unsafeInt of [
      "9007199254740992",
      "9007199254740993",
      "-9007199254740993",
      "9007199254740991.0000000000000001",
    ]) {
      const res = validateAndBuildFormValues(
        EDGE_FIELDS,
        {
          tags: [],
          count: unsafeInt,
          startDate: "2025-02-29",
          cutover: "2025-02-29T25:61:00Z",
        },
        t,
      );
      expect(res.values).toBeUndefined();
      expect(res.errors.count).toBe("Enter a whole number.");
      expect(res.errors.startDate).toBe("Enter a date as YYYY-MM-DD.");
      expect(res.errors.cutover).toContain("ISO 8601 date-time");
    }
  });
});

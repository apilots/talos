// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { UserFormParams } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { FormPanel } from "./FormPanel";

const FORM_PARAMS: UserFormParams = {
  title: "Deploy Config",
  description: "Configure rollout settings",
  fields: [
    {
      name: "email",
      label: "Contact Email",
      description: null,
      required: true,
      kind: { type: "text", minLength: 5, maxLength: 64, format: "email", default: null },
    },
    {
      name: "env",
      label: "Environment",
      description: null,
      required: true,
      kind: {
        type: "singleSelect",
        options: [
          { id: "staging", label: "Staging", description: null },
          { id: "prod", label: "Production", description: "Live traffic" },
        ],
        default: "staging",
      },
    },
    {
      name: "regions",
      label: "Regions",
      description: null,
      required: true,
      kind: {
        type: "multiSelect",
        options: [
          { id: "us", label: "US", description: null },
          { id: "eu", label: "EU", description: null },
          { id: "ap", label: "AP", description: null },
        ],
        minItems: 1,
        maxItems: 2,
        default: ["us"],
      },
    },
    {
      name: "dryRun",
      label: "Dry Run",
      description: null,
      required: false,
      kind: { type: "boolean", default: true },
    },
    {
      name: "replicas",
      label: "Replicas",
      description: null,
      required: true,
      kind: { type: "number", integer: true, minimum: 1, maximum: 5, default: 2 },
    },
  ],
};

describe("FormPanel", () => {
  afterEach(cleanup);

  it("validates required, format, range, and item limits inline before submitting", () => {
    const onSubmit = vi.fn();
    render(<FormPanel disabled={false} onSubmit={onSubmit} params={FORM_PARAMS} />);

    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("This field is required.")).toBeTruthy();

    fireEvent.change(screen.getByLabelText(/Contact Email/), { target: { value: "invalid" } });
    fireEvent.change(screen.getByLabelText(/Replicas/), { target: { value: "2.5" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "EU" }));
    fireEvent.click(screen.getByRole("checkbox", { name: "AP" }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(screen.getByText("Enter a valid email address.")).toBeTruthy();
    expect(screen.getByText("Enter a whole number.")).toBeTruthy();
    expect(screen.getByText("Select at most 2 option(s).")).toBeTruthy();

    fireEvent.change(screen.getByLabelText(/Contact Email/), { target: { value: "ops@example.com" } });
    fireEvent.change(screen.getByLabelText(/Replicas/), { target: { value: "4" } });
    fireEvent.click(screen.getByRole("checkbox", { name: "AP" }));
    fireEvent.click(screen.getByRole("radio", { name: /Production/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Dry Run/ }));
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));

    expect(onSubmit).toHaveBeenCalledWith({
      type: "submitted",
      values: {
        email: { type: "text", value: "ops@example.com" },
        env: { type: "single", value: "prod" },
        regions: { type: "multi", value: ["us", "eu"] },
        dryRun: { type: "boolean", value: false },
        replicas: { type: "number", value: 4 },
      },
    });
  });

  it("submits cancellation without requiring field values", () => {
    const onSubmit = vi.fn();
    render(<FormPanel disabled={false} onSubmit={onSubmit} params={FORM_PARAMS} />);

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onSubmit).toHaveBeenCalledWith({ type: "cancelled" });
  });
});

// @vitest-environment jsdom
import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import "@testing-library/jest-dom/vitest";
import { expect, it } from "vitest";
import { MemoryRouter } from "react-router-dom";
import { TalosApiError } from "@talos/sdk-browser";
import "@/shared/i18n/setup";
import { render, composer, startTurn, computer } from "./ChatHomePage.test-support";
import { ChatHomePage } from "./ChatHomePage";

it("keeps the Cloud Talo draft until its model is configured, without blocking Local", async () => {
  const user = userEvent.setup();
  composer.real = true;
  computer.phase = "ready";
  composer.catalog.mockReturnValue(new TalosApiError({
    code: "providerUnavailable", message: "Missing default model.",
    localization: { type: "modelNotConfigured", provider: "anthropic", model: "missing" },
  }));
  render(<MemoryRouter><ChatHomePage /></MemoryRouter>);
  expect(screen.queryByText("No model configured")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Computer Local" }));
  await user.click(await screen.findByRole("menuitem", { name: "Cloud Talo" }));
  expect(screen.getByRole("button", { name: "Set up a model" })).toBeVisible();
  const input = screen.getByRole("textbox");
  await user.type(input, "Run tests{Enter}");
  expect(input).toHaveValue("Run tests");
  expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
  expect(startTurn).not.toHaveBeenCalled();
  composer.catalog.mockReset();
  await user.type(input, "!");
  expect(screen.queryByText("No model configured")).toBeNull();
  expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
});

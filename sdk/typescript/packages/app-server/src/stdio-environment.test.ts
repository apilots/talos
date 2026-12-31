import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { filterAppServerEnvironment } from "./stdio";

describe("filterAppServerEnvironment", () => {
  it("preserves runtime variables while excluding inherited credentials", () => {
    expect(
      filterAppServerEnvironment({
        TALOS_HOME: "/tmp/talos",
        TALOS_LLM_ANTHROPIC_API_KEY: "sk-test",
        HOME: "/Users/example",
        PATH: "/usr/bin",
        ZDOTDIR: "/Users/example/.config/zsh",
        JAVA_HOME: "/opt/java",
        NVM_DIR: "/Users/example/.nvm",
        CLIENT_SECRET: "ignored",
        DATABASE_PASSWORD: "ignored",
        AWS_ACCESS_KEY_ID: "ignored",
        github_token: "ignored",
        ANTHROPIC_API_KEY: "ignored",
        SHELL: "/bin/zsh",
        TMPDIR: "/tmp",
        USER: "example",
        APPLE_INTERNAL: "ignored",
        npm_config_user_agent: "ignored",
      }),
    ).toEqual({
      TALOS_HOME: "/tmp/talos",
      TALOS_LLM_ANTHROPIC_API_KEY: "sk-test",
      HOME: "/Users/example",
      PATH: "/usr/bin",
      ZDOTDIR: "/Users/example/.config/zsh",
      JAVA_HOME: "/opt/java",
      NVM_DIR: "/Users/example/.nvm",
      SHELL: "/bin/zsh",
      TMPDIR: "/tmp",
      USER: "example",
      APPLE_INTERNAL: "ignored",
      npm_config_user_agent: "ignored",
    });
  });
});

it("matches the shared inherited runtime environment policy", () => {
  const fixture = new URL("../../../../../talos-rs/crates/action/tools-sandbox/src/environment_cases.txt", import.meta.url);
  const cases = readFileSync(fixture, "utf8").trim().split("\n");
  for (const line of cases) {
    const [decision, name] = line.split(" ");
    expect(Object.hasOwn(filterAppServerEnvironment({ [name]: "fixture" }), name), name).toBe(decision === "allow");
  }
});

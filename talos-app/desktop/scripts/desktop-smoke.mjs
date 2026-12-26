import { spawn } from "node:child_process";
import { copyFileSync, chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { connectCdp, waitForPage, waitForExpression, waitForEvaluate } from "./desktop-cdp.mjs";
import { evaluate } from "./desktop-smoke-evaluate.mjs";
import { verifySidebarFocus } from "./desktop-smoke-focus.mjs";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const desktopDir = path.resolve(scriptDir, "..");
const repoRoot = path.resolve(desktopDir, "../..");
const artifactDir = process.env.TALOS_SCENARIO_REPORT_DIR
  ? path.join(process.env.TALOS_SCENARIO_REPORT_DIR, "desktop-smoke")
  : path.resolve(repoRoot, ".tmp/desktop-smoke", timestamp());
const smokeHome = process.env.TALOS_E2E_TMP_ROOT
  ? path.join(process.env.TALOS_E2E_TMP_ROOT, "desktop-smoke-home")
  : path.join(artifactDir, "home");
const talosHome = path.join(smokeHome, ".talos");
const talosConfigTemplate = process.env.TALOS_TEST_CONFIG_TEMPLATE ?? path.join(repoRoot, "conf/talos-dev.yaml");
const talosConfig = path.join(talosHome, "conf/talos.yaml");
const modeSmokeFiles = [1, 2, 3].map((index) =>
  path.join(talosHome, "workspace-talos", "anonymous", `desktop-mode-smoke-${index}.txt`)
);
const explicitAppServerBin = process.env.TALOS_APP_SERVER_BIN;
const appServerBin = explicitAppServerBin ?? path.resolve(repoRoot, "talos-rs/target/debug/app-server");
const appExecutable = process.env.TALOS_DESKTOP_SMOKE_APP;
let cdp;

if (!appExecutable && !existsSync(appServerBin)) {
  throw new Error(`Missing app-server binary: ${appServerBin}. Run: cargo build -p app-server --bin app-server`);
}

const isMockModelMode = process.env.TALOS_E2E_CASE_MODEL_MODE === "mock";

mkdirSync(artifactDir, { recursive: true });
configureSmokeHome();

const debugPort = await findAvailablePort(Number(process.env.TALOS_DESKTOP_DEBUG_PORT ?? 9223));
const appCommand = appExecutable ?? "electron";
const appArgs = appExecutable
  ? [`--remote-debugging-port=${debugPort}`]
  : [desktopDir, `--remote-debugging-port=${debugPort}`];
if (process.platform === "darwin") {
  appArgs.push("--use-mock-keychain", "--password-store=basic", `--user-data-dir=${path.join(smokeHome, "electron-profile")}`);
}
const childEnv = {
  ...process.env,
  HOME: smokeHome,
  TALOS_HOME: talosHome,
  TALOS_CONFIG: talosConfig,
  ...(!appExecutable ? { TALOS_RESOURCE_DIR: repoRoot } : {}),
};
if (isMockModelMode) {
  for (const key of Object.keys(childEnv)) {
    if (key.startsWith("TALOS_LLM_")) {
      delete childEnv[key];
    }
  }
} else {
  childEnv.TALOS_LLM_ANTHROPIC_API_KEY =
    process.env.TALOS_LLM_ANTHROPIC_API_KEY ?? "desktop-smoke-dummy";
}
if (!appExecutable || explicitAppServerBin) {
  childEnv.TALOS_APP_SERVER_BIN = appServerBin;
}

function configureSmokeHome() {
  const confRoot = path.join(talosHome, "conf");
  const workspaceRoot = path.join(talosHome, "workspace-talos", "anonymous");
  const skillRoot = path.join(smokeHome, ".agents", "skills", "desktop-smoke");
  mkdirSync(confRoot, { recursive: true });
  mkdirSync(workspaceRoot, { recursive: true });
  mkdirSync(skillRoot, { recursive: true });
  const config = readFileSync(talosConfigTemplate, "utf8");
  writeFileSync(talosConfig, config);
  if (!isMockModelMode && existsSync(path.join(repoRoot, ".env"))) {
    copyFileSync(path.join(repoRoot, ".env"), path.join(talosHome, ".env"));
    chmodSync(path.join(talosHome, ".env"), 0o600);
  }
  modeSmokeFiles.forEach((file, index) => {
    writeFileSync(file, `DESKTOP_MODE_CONTENT_${index + 1}\n`);
  });
  writeFileSync(
    path.join(skillRoot, "SKILL.md"),
    `---
name: desktop-smoke
description: Desktop smoke skill.
---

Desktop smoke skill.
`,
  );
}

const electron = spawn(appCommand, appArgs, {
  cwd: appExecutable ? path.dirname(appExecutable) : desktopDir,
  env: childEnv,
  stdio: ["ignore", "pipe", "pipe"],
});

const logs = [];
electron.stdout.on("data", (chunk) => logs.push(chunk.toString("utf8")));
electron.stderr.on("data", (chunk) => logs.push(chunk.toString("utf8")));

try {
  const page = await waitForPage(debugPort, 90_000);
  cdp = await connectCdp(page.webSocketDebuggerUrl);

  await cdp.call("Runtime.enable");
  await cdp.call("Page.enable");
  await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
  await waitForExpression(cdp, "document.title === 'Talos'", 30_000);
  const serverInfo = await evaluate(cdp, "window.talos.connect().then((response) => { if (response.status === 'error') throw response.error; return response.data.server_info; })");

  if (serverInfo?.auth_enabled === true) {
    await waitForExpression(
      cdp,
      "Array.from(document.querySelectorAll('button')).some((button) => (button.textContent || '').includes('Talos Cloud'))",
      30_000,
    );
    throw new Error("Desktop smoke does not automate Talos Cloud browser login. Run this smoke with gateway.auth=false or validate auth manually.");
  }

  await installSmokeInvoke(cdp);

  const modelCount = await waitForEvaluate(
    cdp,
    "window.__talosSmokeInvoke('model/list', {}).then((r) => r.models?.length ?? r.data?.length ?? 0)",
    30_000,
  );
  const account = await waitForEvaluate(
    cdp,
    "window.__talosSmokeInvoke('user/current', {})",
    30_000,
  );
  const skillCount = await waitForEvaluate(
    cdp,
    "window.__talosSmokeInvoke('skills/list', { include_disabled: false }).then((r) => r.data?.length ?? 0)",
    30_000,
  );
  const skillSuggestionCount = await waitForEvaluate(
    cdp,
    "window.__talosSmokeInvoke('skills/suggest', { query: '', limit: 5 }).then((r) => r.data?.length ?? 0)",
    30_000,
  );
  const adminVisible = await evaluate(
    cdp,
    "Array.from(document.querySelectorAll('a')).some((a) => (a.textContent || '').toLowerCase().includes('admin') || (a.getAttribute('href') || '').includes('/admin'))",
  );

  assert(Number.isInteger(modelCount) && modelCount >= 0, "model/list did not return a model count.");
  assert(skillCount > 0, "skills/list returned no discoverable skills.");
  assert(skillSuggestionCount > 0, "skills/suggest returned no discoverable skills.");
  assert(typeof serverInfo?.auth_enabled === "boolean", `desktop server info did not include auth state: ${JSON.stringify(serverInfo)}`);
  assert(account?.user?.role === "user", `user/current did not reflect open-mode anonymous user role: ${JSON.stringify(account)}`);
  assert(account?.user?.type === "free", `user/current did not reflect open-mode anonymous user type: ${JSON.stringify(account)}`);
  assert(adminVisible === false, "Admin navigation should not be rendered in Talos.");

  await evaluate(cdp, "location.hash = '#/'; undefined");
  await waitForExpression(cdp, "Boolean(document.querySelector('[data-smoke=\"chat-composer-input\"]'))", 30_000);
  await captureScreenshot(cdp, path.join(artifactDir, "home.png"));
  await verifySidebarFocus(cdp, name => captureScreenshot(cdp, path.join(artifactDir, name)));
  await installSmokeInvoke(cdp);

  const interaction = process.env.TALOS_DESKTOP_SMOKE_INTERACTION === "1"
    ? await runInteractionSmoke(cdp, artifactDir)
    : null;

  const routeInteractions = [];
  const linkedRoutes = [
    ["plugins", "#/plugins"],
    ["files", "#/files"],
  ];

  for (const [name, route] of linkedRoutes) {
    await clickAnchorByHash(cdp, route);
    await waitForHash(cdp, route, 30_000);
    await captureScreenshot(cdp, path.join(artifactDir, `${name}.png`));
    routeInteractions.push({ name, route, method: "click" });
  }

  await clickAccountMenuSettings(cdp);
  await waitForHash(cdp, "#/settings", 30_000);
  await captureScreenshot(cdp, path.join(artifactDir, "settings.png"));
  routeInteractions.push({ name: "settings", route: "#/settings", method: "click" });

  const settingsRoutes = [
    ["settings-models", "#/settings/models"],
    ["settings-personalization", "#/settings/personalization"],
    ["settings-appearance", "#/settings/appearance"],
    ["settings-server", "#/settings/server"],
  ];
  for (const [name, route] of settingsRoutes) {
    await clickAnchorByHash(cdp, route);
    await waitForHash(cdp, route, 30_000);
    await captureScreenshot(cdp, path.join(artifactDir, `${name}.png`));
    routeInteractions.push({ name, route, method: "click" });
  }

  const directRoutes = [
    ["memory", "#/memory"],
  ];
  for (const [name, route] of directRoutes) {
    await evaluate(cdp, `location.hash = ${JSON.stringify(route)}; undefined`);
    await waitForHash(cdp, route, 30_000);
    await captureScreenshot(cdp, path.join(artifactDir, `${name}.png`));
    routeInteractions.push({ name, route, method: "direct-hash" });
  }

  await evaluate(cdp, "location.hash = '#/settings/server'; undefined");
  await waitForExpression(cdp, "location.hash === '#/settings/server'", 30_000);
  await waitForExpression(cdp, "(document.body.textContent || '').includes('Local runtime')", 30_000);

  await clickAnchorByHash(cdp, "#/settings/models");
  await waitForHash(cdp, "#/settings/models", 30_000);
  await waitForExpression(
    cdp,
    `(() => {
      const text = document.body.textContent || "";
      return !text.includes("Loading configuration") && !text.includes("加载配置中");
    })()`,
    30_000,
  );
  await waitForExpression(
    cdp,
    `(() => {
      const text = document.body.textContent || "";
      return (text.includes("Models") || text.includes("模型")) &&
        (text.includes("Active Provider") ||
          text.includes("当前 Provider") ||
          ["Anthropic", "OpenAI", "Bailian", "Ollama"].every((label) => text.includes(label)));
    })()`,
    30_000,
  );

  const report = {
    status: "passed",
    artifactDir,
    appCommand,
    appServerBin: appExecutable && !explicitAppServerBin ? "bundled" : appServerBin,
    debugPort,
    account,
    serverInfo,
    modelCount,
    skillCount,
    interaction,
    routes: routeInteractions,
  };
  writeFileSync(path.join(artifactDir, "desktop-smoke-report.json"), `${JSON.stringify(report, null, 2)}\n`);
  console.log(`Desktop smoke passed: ${artifactDir}`);
  cdp.close();
  cdp = undefined;
} catch (error) {
  if (cdp) {
    try {
      await captureScreenshot(cdp, path.join(artifactDir, "failure.png"));
      const failureState = await evaluate(cdp, `(async () => {
        const state = {
          hash: location.hash,
          composer: document.querySelector('[data-smoke="chat-composer-send"]')?.getAttribute('aria-label'),
          actions: Array.from(document.querySelectorAll('[data-user-action]')).map(node => node.getAttribute('data-user-action')),
        };
        const sessionId = (${sessionIdFromRoute})(location.hash);
        if (!sessionId || !window.__talosSmokeInvoke) return state;
        const response = await window.__talosSmokeInvoke('session/active_turn', { sessionId });
        const turn = response.activeTurn;
        const action = turn?.pendingInput?.type === 'userAction' ? turn.pendingInput.action : null;
        return { ...state, activeTurn: turn?.state ?? null,
          pendingAction: action ? { actionId: action.actionId, itemId: action.itemId, type: action.params.type } : null };
      })()`);
      writeFileSync(path.join(artifactDir, "failure-state.json"), `${JSON.stringify(failureState, null, 2)}\n`);
    } catch (captureError) {
      logs.push(`Failure evidence capture failed: ${errorMessage(captureError)}`);
    }
  }
  writeFileSync(path.join(artifactDir, "desktop-smoke-error.log"), `${errorMessage(error)}\n\n${logs.join("")}`);
  throw error;
} finally {
  electron.kill("SIGTERM");
  await sleep(500);
  if (electron.exitCode === null) {
    electron.kill("SIGKILL");
  }
  cdp?.close?.();
  rmSync(path.join(talosHome, ".env"), { force: true });
}

function sessionIdFromRoute(hash) {
  const match = /^#\/sessions\/([^/?#]+)/.exec(hash);
  return match ? decodeURIComponent(match[1]) : undefined;
}

async function runInteractionSmoke(cdp, outputDir) {
  await sendComposerMessage(cdp, "Reply with exactly DESKTOP_INTERACTION_READY");
  await waitForExpression(cdp, "location.hash.startsWith('#/sessions/')", 30_000);
  const sessionId = await evaluate(cdp, `(${sessionIdFromRoute})(location.hash)`);
  assert(sessionId, "Desktop interaction did not create a session.");
  let completedTurn = await waitForCompletedTurnAfter(cdp, sessionId, -1, 60_000);
  await evaluate(
    cdp,
    `history.replaceState(null, document.title, ${JSON.stringify(`#/sessions/${sessionId}`)}); location.reload(); undefined`,
  );
  await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
  await installSmokeInvoke(cdp);
  await waitForHash(cdp, `#/sessions/${sessionId}`, 30_000);
  await sleep(1_000);
  await captureScreenshot(cdp, path.join(outputDir, "interaction-reloaded.png"));
  const reloadState = await evaluate(
    cdp,
    `(() => {
      const button = document.querySelector('[data-smoke="chat-composer-send"]');
      return {
        bodyText: (document.body.textContent || '').slice(0, 2_000),
        button: button ? { disabled: button.disabled, ariaLabel: button.getAttribute('aria-label') } : null,
        hash: location.hash,
      };
    })()`,
  );
  writeFileSync(path.join(outputDir, "interaction-reloaded.json"), `${JSON.stringify(reloadState, null, 2)}\n`);
  await waitForComposerIdle(cdp, 60_000);
  const session = await waitForEvaluate(
    cdp,
    `window.__talosSmokeInvoke('session/get', { sessionId: ${JSON.stringify(sessionId)} }).then((response) => {
      if (!response.session) throw new Error('session not available');
      return response.session;
    })`,
    30_000,
  );
  const permissionModes = [
    ["askForApproval", "ask-for-approval", "Ask for approval"],
    ["approveForMe", "approve-for-me", "Approve for me"],
    ["fullAccess", "full-access", "Full access"],
  ];
  const modeResults = [];
  for (const [mode, screenshotName, label] of permissionModes) {
    await evaluate(
      cdp,
      `window.__talosSmokeInvoke('session/patch', {
        sessionId: ${JSON.stringify(sessionId)},
        conf: { modelSelection: null, userPermissionMode: ${JSON.stringify(mode)} },
        currentDirectory: null
      }).then((response) => {
        if (response.session?.effectiveMode !== ${JSON.stringify(mode)}) {
          throw new Error('session permission mode was not updated');
        }
        return response.session;
      })`,
    );
    await evaluate(cdp, "location.reload(); undefined");
    await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
    await installSmokeInvoke(cdp);
    await waitForHash(cdp, `#/sessions/${sessionId}`, 30_000);
    await waitForComposerIdle(cdp, 60_000);
    await waitForExpression(
      cdp,
      `(document.body.textContent || '').includes(${JSON.stringify(label)})`,
      30_000,
    );

    const marker = `DESKTOP_MODE_${mode}_OK`;
    await sendComposerMessage(
      cdp,
      `You must make exactly three independent Read tool calls, one for each exact path in this order: ${modeSmokeFiles.join(", ")}. Do not call any other tool. After all three tool results, respond with exactly ${marker}`,
    );
    completedTurn = await waitForCompletedTurnAfter(
      cdp,
      sessionId,
      completedTurn.completedEventSeq,
      90_000,
    );
    await waitForComposerIdle(cdp, 60_000);
    const modeHistory = summarizeCompletedTurn(completedTurn);
    assert(
      modeHistory?.stopReason === "endTurn",
      `Mode ${mode} did not end: ${JSON.stringify(modeHistory)}`,
    );
    assert(
      modeHistory?.toolCalls?.length === 3,
      `Mode ${mode} did not execute three tools: ${JSON.stringify(modeHistory)}`,
    );
    assert(
      modeHistory.toolCalls.every(
        (call) => call.name === "Read" && call.status === "completed" && call.hasResult
      ),
      `Mode ${mode} tool calls were not terminal: ${JSON.stringify(modeHistory)}`,
    );
    assert(
      modeHistory?.metrics?.toolCalls === 3,
      `Mode ${mode} metrics were incorrect: ${JSON.stringify(modeHistory)}`,
    );
    await evaluate(cdp, "location.reload(); undefined");
    await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
    await installSmokeInvoke(cdp);
    await waitForHash(cdp, `#/sessions/${sessionId}`, 30_000);
    await waitForComposerIdle(cdp, 60_000);
    await waitForExpression(
      cdp,
      `(document.body.textContent || '').includes(${JSON.stringify(marker)})`,
      30_000,
    );
    await sleep(500);
    await captureScreenshot(cdp, path.join(outputDir, `permission-${screenshotName}.png`));
    modeResults.push({ mode, ...modeHistory });
  }

  await sendComposerMessage(
    cdp,
    "You must call AskUserQuestion exactly once. Use header Desktop Choice, question Choose delivery, and exactly these options: id now, label Now, description Deliver now; id later, label Later, description Deliver later. After receiving the answer, respond with exactly DESKTOP_QUESTION_OPTION_OK",
  );
  await waitForExpression(
    cdp,
    "Boolean(document.querySelector('section[data-user-action=\"question\"]')) && (document.body.textContent || '').includes('Desktop Choice')",
    60_000,
  );
  const pendingBeforeRefresh = await waitForPendingUserAction(cdp, sessionId, 30_000, "question");
  const actionIdBeforeRefresh = pendingBeforeRefresh.actionId;
  await evaluate(cdp, "location.reload(); undefined");
  await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
  await installSmokeInvoke(cdp);
  await waitForHash(cdp, `#/sessions/${sessionId}`, 30_000);
  await waitForExpression(
    cdp,
    "Boolean(document.querySelector('section[data-user-action=\"question\"]')) && (document.body.textContent || '').includes('Desktop Choice')",
    60_000,
  );
  const pendingAfterRefresh = await waitForPendingUserAction(cdp, sessionId, 30_000, "question");
  assert(
    pendingAfterRefresh.actionId === actionIdBeforeRefresh,
    `Desktop refresh changed the pending action: ${JSON.stringify({ pendingBeforeRefresh, pendingAfterRefresh })}`,
  );
  await clickButtonInUserAction(cdp, "Now");
  await waitForUserActionClosed(cdp, 60_000);
  completedTurn = await waitForCompletedTurnAfter(
    cdp,
    sessionId,
    completedTurn.completedEventSeq,
    60_000,
  );

  await sendComposerMessage(
    cdp,
    "You must call AskUserQuestion exactly once. Use header Desktop Choice, question Choose delivery, and exactly these options: id now, label Now, description Deliver now; id later, label Later, description Deliver later. After receiving the answer, respond with exactly DESKTOP_QUESTION_OTHER_OK",
  );
  await waitForExpression(
    cdp,
    "Boolean(document.querySelector('section[data-user-action=\"question\"]'))",
    60_000,
  );
  const secondQuestion = await waitForPendingUserAction(
    cdp,
    sessionId,
    30_000,
    "question",
    actionIdBeforeRefresh,
  );
  await clickButtonInUserAction(cdp, "Other");
  await setElementValue(cdp, "section[data-user-action=\"question\"] input[aria-label=Other]", "Use a staged rollout");
  const submitted = await evaluate(
    cdp,
    `(() => {
      const section = document.querySelector('section[data-user-action="question"]');
      const button = section?.querySelector('button[aria-label="Submit response"]');
      if (!button || button.disabled) return false;
      button.click();
      return true;
    })()`,
  );
  assert(submitted, "Other response submit button was not actionable.");
  await waitForUserActionClosed(cdp, 60_000);
  completedTurn = await waitForCompletedTurnAfter(
    cdp,
    sessionId,
    completedTurn.completedEventSeq,
    60_000,
  );

  const approvalMarker = path.join(
    talosHome,
    "workspace-talos",
    "anonymous",
    "desktop-approval-marker",
  );
  await evaluate(
    cdp,
    `window.__talosSmokeInvoke('session/patch', {
      sessionId: ${JSON.stringify(sessionId)},
      conf: { modelSelection: null, userPermissionMode: 'askForApproval' },
      currentDirectory: null
    }).then((response) => {
      if (response.session?.effectiveMode !== 'askForApproval') {
        throw new Error('session permission mode was not updated');
      }
      return response.session;
    })`,
  );
  await sendComposerMessage(
    cdp,
    `You must call Bash exactly once with this exact command: printf desktop-approval >> '${approvalMarker}'. Do not call any other tool. After the tool result, respond with exactly DESKTOP_APPROVAL_OK`,
  );
  await waitForExpression(
    cdp,
    "Boolean(document.querySelector('section[data-user-action=\"sandbox-approval\"]'))",
    60_000,
  );
  await waitForPendingUserAction(
    cdp,
    sessionId,
    30_000,
    "sandboxApproval",
    secondQuestion.actionId,
  );
  await clickButtonInUserAction(cdp, "Allow once", "sandbox-approval");
  await waitForUserActionClosed(cdp, 60_000);
  completedTurn = await waitForCompletedTurnAfter(
    cdp,
    sessionId,
    completedTurn.completedEventSeq,
    60_000,
  );
  assert(
    readFileSync(approvalMarker, "utf8") === "desktop-approval",
    "Desktop AllowOnce did not execute the approved command exactly once.",
  );
  await evaluate(cdp, "location.reload(); undefined");
  await waitForExpression(cdp, "Boolean(window.talos)", 30_000);
  await installSmokeInvoke(cdp);
  await waitForHash(cdp, `#/sessions/${sessionId}`, 30_000);
  await waitForComposerIdle(cdp, 60_000);
  await captureScreenshot(cdp, path.join(outputDir, "interaction.png"));

  const activeTurn = await evaluate(
    cdp,
    `window.__talosSmokeInvoke('session/active_turn', { sessionId: ${JSON.stringify(sessionId)} }).then((response) => response.activeTurn)`,
  );
  assert(
    activeTurn === null,
    `Desktop interaction retained a nonterminal Turn: ${JSON.stringify(activeTurn)}`,
  );
  return {
    sessionId,
    initialEffectiveMode: session.effectiveMode,
    lastCompletedTurnId: completedTurn.identity.turnId,
    permissionModes: modeResults,
  };
}

function installSmokeInvoke(cdp) {
  return evaluate(
    cdp,
    `(() => {
      const raw = window.localStorage?.getItem("talos-web-ui");
      const token = raw ? JSON.parse(raw)?.state?.connection?.authToken : "";
      window.__talosSmokeActorCredentials = token
        ? { credential: { type: "existing_session_token", token } }
        : null;
      window.__talosSmokeInvoke = (method, params) => window.talos.invoke(
        method,
        params,
        window.__talosSmokeActorCredentials
          ? { actorCredentials: window.__talosSmokeActorCredentials }
          : undefined
      ).then((response) => {
        if (response.status === "error") throw response.error;
        return response.data;
      });
      return true;
    })()`,
  );
}

async function sendComposerMessage(cdp, message) {
  await setElementValue(cdp, '[data-smoke="chat-composer-input"]', message);
  await waitForExpression(cdp, `(() => {
    const button = document.querySelector('[data-smoke="chat-composer-send"]');
    return Boolean(button && !button.disabled && button.getAttribute('aria-label') === 'Send');
  })()`, 30_000);
  const sent = await evaluate(
    cdp,
    `(() => {
      const button = document.querySelector('[data-smoke="chat-composer-send"]');
      if (!button || button.disabled) return false;
      button.click();
      return true;
    })()`,
  );
  assert(sent, "Chat composer send button was not actionable.");
}

async function setElementValue(cdp, selector, value) {
  const updated = await evaluate(
    cdp,
    `(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (!element) return false;
      const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set;
      setter.call(element, ${JSON.stringify(value)});
      element.dispatchEvent(new Event('input', { bubbles: true }));
      element.dispatchEvent(new Event('change', { bubbles: true }));
      return true;
    })()`,
  );
  assert(updated, `Input not found: ${selector}`);
}

async function clickButtonByExactText(cdp, text) {
  const clicked = await evaluate(
    cdp,
    `(() => {
      const text = ${JSON.stringify(text)};
      const button = Array.from(document.querySelectorAll('button')).find(
        (candidate) => (candidate.textContent || '').trim() === text && !candidate.disabled
      );
      if (!button) return false;
      button.click();
      return true;
    })()`,
  );
  assert(clicked, `Button not found: ${text}`);
}

async function clickButtonInUserAction(cdp, text, actionType = "question") {
  const clicked = await evaluate(
    cdp,
    `(() => {
      const section = document.querySelector('section[data-user-action=${JSON.stringify(actionType)}]');
      const text = ${JSON.stringify(text)};
      const button = Array.from(section?.querySelectorAll('button') || []).find(
        (candidate) => !candidate.disabled && (
          candidate.textContent.trim() === text ||
          Array.from(candidate.querySelectorAll('span')).some((label) => label.textContent.trim() === text)
        )
      );
      if (!button) return false;
      button.click();
      return true;
    })()`,
  );
  assert(clicked, `User action button not found: ${text}`);
}

function waitForComposerIdle(cdp, timeoutMs) {
  return waitForExpression(
    cdp,
    `(() => {
      const button = document.querySelector('[data-smoke="chat-composer-send"]');
      return Boolean(button && button.getAttribute('aria-label') === 'Send');
    })()`,
    timeoutMs,
  );
}

async function waitForActiveTurnState(cdp, sessionId, state, timeoutMs) {
  const startedAt = Date.now();
  let lastActiveTurn = null;
  let lastError = null;
  while (Date.now() - startedAt < timeoutMs) {
    let response;
    try {
      response = await evaluate(
        cdp,
        `window.__talosSmokeInvoke('session/active_turn', { sessionId: ${JSON.stringify(sessionId)} })`,
      );
    } catch (error) {
      lastError = error;
      if (error.code !== "resourceNotFound") {
        throw error;
      }
      await sleep(300);
      continue;
    }
    lastActiveTurn = response.activeTurn ?? null;
    if (lastActiveTurn?.state === state) {
      return lastActiveTurn;
    }
    await sleep(300);
  }
  throw new Error(
    `Timed out waiting for active Turn state ${state}: ${JSON.stringify(lastActiveTurn)}\n${errorMessage(lastError)}`,
  );
}

async function waitForCompletedTurnAfter(cdp, sessionId, completedEventSeq, timeoutMs) {
  const startedAt = Date.now();
  let lastTurn = null;
  let lastError = null;
  while (Date.now() - startedAt < timeoutMs) {
    let response;
    try {
      response = await evaluate(
        cdp,
        `window.__talosSmokeInvoke('session/history', {
          sessionId: ${JSON.stringify(sessionId)},
          cursor: null,
          limit: null
        })`,
      );
    } catch (error) {
      lastError = error;
      if (error.code !== "resourceNotFound") {
        throw error;
      }
      await sleep(300);
      continue;
    }
    lastTurn = response.data?.at(-1) ?? null;
    if (lastTurn?.completedEventSeq > completedEventSeq) {
      if (lastTurn.result?.status === "completed") {
        return lastTurn;
      }
      throw new Error(`Turn failed while waiting for completion: ${JSON.stringify(lastTurn)}`);
    }
    await sleep(300);
  }
  throw new Error(
    `Timed out waiting for a completed Turn after event ${completedEventSeq}: ${JSON.stringify(lastTurn)}\n${errorMessage(lastError)}`,
  );
}

async function waitForPendingUserAction(
  cdp,
  sessionId,
  timeoutMs,
  expectedType,
  previousActionId = null,
) {
  await waitForActiveTurnState(cdp, sessionId, "waitingForInput", timeoutMs);
  return waitForEvaluate(
    cdp,
    `window.__talosSmokeInvoke('timeline/recover', {
      sessionId: ${JSON.stringify(sessionId)},
      afterEventId: null,
      replayLimit: null
    }).then((response) => {
      const action = response.replay.events
        .map((entry) => entry.event.data.payload)
        .reverse()
        .find((payload) => payload.type === 'waitingForInput' && payload.data?.type === 'userAction')
        ?.data.action ?? null;
      if (!action?.actionId) {
        throw new Error('Desktop pending ' + ${JSON.stringify(expectedType)} + ' did not expose an action id.');
      }
      if (${JSON.stringify(previousActionId)} && action.actionId === ${JSON.stringify(previousActionId)}) {
        throw new Error('Desktop pending ' + ${JSON.stringify(expectedType)} + ' is still stale action ' + action.actionId);
      }
      if (action.params?.type !== ${JSON.stringify(expectedType)}) {
        throw new Error('Desktop pending action had unexpected type: ' + JSON.stringify(action));
      }
      return action;
    })`,
    timeoutMs,
  );
}

function summarizeCompletedTurn(turn) {
  const output = turn?.result?.status === "completed" ? turn.result.result : null;
  const blocks = output?.messages?.flatMap((message) => message.blocks) ?? [];
  const results = new Set(
    blocks
      .filter((block) => block.content.type === "toolResult")
      .map((block) => block.content.data.callId),
  );
  return {
    stopReason: output?.completion?.stopReason,
    toolCalls: blocks
      .filter((block) => block.content.type === "toolCall")
      .map((block) => ({
        name: block.content.data.name,
        status: block.status,
        hasResult: results.has(block.content.data.callId),
      })),
    metrics: output?.metrics,
  };
}

async function waitForUserActionClosed(cdp, timeoutMs) {
  await waitForExpression(
    cdp,
    "!document.querySelector('section[data-user-action]')",
    timeoutMs,
  );
  await waitForComposerIdle(cdp, timeoutMs);
}

async function findAvailablePort(start) {
  for (let port = start; port < start + 100; port += 1) {
    if (await isPortFree(port)) {
      return port;
    }
  }
  throw new Error(`No available debug port found from ${start}.`);
}

function isPortFree(port) {
  return new Promise((resolve) => {
    const server = net.createServer();
    server.once("error", () => resolve(false));
    server.once("listening", () => {
      server.close(() => resolve(true));
    });
    server.listen(port, "127.0.0.1");
  });
}

async function captureScreenshot(cdp, outputPath) {
  const result = await cdp.call("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  writeFileSync(outputPath, Buffer.from(result.data, "base64"));
}

async function clickAnchorByHash(cdp, hash) {
  await waitForExpression(
    cdp,
    `(() => {
      const target = ${JSON.stringify(hash)};
      const anchor = Array.from(document.querySelectorAll("a")).find((candidate) => {
        const href = candidate.getAttribute("href") || "";
        return candidate.hash === target || href === target || href.endsWith(target);
      });
      if (!anchor) return false;
      anchor.click();
      return true;
    })()`,
    30_000,
  );
}

async function clickAccountMenuSettings(cdp) {
  const opened = await evaluate(
    cdp,
    `(() => {
      const button = document.querySelector("button[aria-label=Anonymous]");
      if (!button) return false;
      button.click();
      return true;
    })()`,
  );
  assert(opened, "Account menu button not found.");
  await waitForExpression(
    cdp,
    "Array.from(document.querySelectorAll('a')).some((anchor) => anchor.hash === '#/settings' || (anchor.getAttribute('href') || '').endsWith('#/settings'))",
    30_000,
  );
  await clickAnchorByHash(cdp, "#/settings");
}

function waitForHash(cdp, hash, timeoutMs) {
  return waitForExpression(cdp, `location.hash === ${JSON.stringify(hash)}`, timeoutMs);
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function sleep(ms) {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function timestamp() {
  return new Date().toISOString().replace(/[-:]/g, "").replace(/\..+$/, "").replace("T", "_");
}

function errorMessage(error) {
  return error instanceof Error ? error.stack ?? error.message : String(error);
}

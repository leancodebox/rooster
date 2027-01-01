// Optional isolated UI check. Run from the repo root with Chrome and playwright-core.
import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
const root = mkdtempSync(tmpdir() + "/rooster-ui-");
const child = spawn(process.cwd() + "/target/release/rooster", [], {
  cwd: root,
  env: {
    SHELL: "/bin/sh",
    PATH: "/usr/bin:/bin",
    HOME: root,
    ROOSTER_DATA_DIR: root,
    ROOSTER_LISTEN: "127.0.0.1:0",
  },
});
let browser, page;
try {
  const url = (await once(child.stderr, "data"))[0]
    .toString()
    .match(/http:\/\/127\.0\.0\.1:\d+/)[0];
  browser = await chromium.launch({ channel: "chrome", headless: true });
  const context = await browser.newContext();
  await context.addInitScript(() => {
    let value;
    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: async (text) => {
          value = text;
        },
        readText: async () => value,
      },
    });
  });
  page = await context.newPage();
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  page.on("response", (r) => {
    if (r.status() >= 400) errors.push([r.url(), r.status()]);
  });
  await page.goto(url);
  const click = (name) =>
    page.getByRole("button", { name, exact: true }).first().click();
  await click("Agent 接入");
  await click("复制 Skill 全文");
  await page.getByText("已复制", { exact: true }).first().waitFor();
  const skill = await page.evaluate(() => navigator.clipboard.readText());
  if (!skill.includes("rooster")) throw Error("skill");
  await page.keyboard.press("Escape");
  await click("创建任务");
  await page.locator("#task-name").fill("UI check");
  await page.locator("#task-command").fill("printf 'ui-verified'");
  await click("保存任务");
  await click("运行一次");
  await page.getByText("成功", { exact: true }).first().click();
  await page.getByText("ui-verified", { exact: true }).first().waitFor();
  if (errors.length) throw Error(JSON.stringify(errors));
  console.log("browser OK");
} finally {
  await browser?.close();
  if (child.exitCode === null && child.signalCode === null) {
    const stopped = once(child, "exit");
    child.kill("SIGTERM");
    await stopped;
  }
  rmSync(root, { recursive: true });
}

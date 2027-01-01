import assert from "node:assert/strict"
import { execFileSync, spawn } from "node:child_process"
import { once } from "node:events"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { createInterface } from "node:readline"
import test from "node:test"
import { chromium } from "playwright-core"

// Resolve the default-feature binary from Cargo, even with a custom target
// directory or a desktop build left over from an earlier test.
const build = execFileSync(
  "cargo",
  [
    "build",
    "--locked",
    "--release",
    "--bin",
    "rooster",
    "--message-format=json-render-diagnostics",
  ],
  {
    cwd: new URL("../../", import.meta.url),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  }
)
const binary = build
  .trim()
  .split("\n")
  .map((line) => JSON.parse(line))
  .find(
    (item) =>
      item.reason === "compiler-artifact" &&
      item.target.name === "rooster" &&
      item.executable
  )?.executable
assert.equal(
  typeof binary,
  "string",
  "Cargo did not report the Rooster executable"
)

test(
  "copy Agent skill, run a task and inspect its log",
  { timeout: 45000 },
  async (t) => {
    const root = mkdtempSync(tmpdir() + "/rooster-ui-")
    const child = spawn(binary, [], {
      cwd: root,
      env: {
        SHELL: "/bin/sh",
        PATH: "/usr/bin:/bin",
        HOME: root,
        ROOSTER_DATA_DIR: root,
        ROOSTER_LISTEN: "127.0.0.1:0",
        ROOSTER_NO_BROWSER: "1",
      },
    })
    const closed = once(child, "close")
    t.after(async () => {
      const timer = setTimeout(() => child.kill("SIGKILL"), 8000)
      try {
        child.kill("SIGTERM")
        const [code] = await closed
        assert.equal(code, 0)
      } finally {
        clearTimeout(timer)
        rmSync(root, { recursive: true })
      }
    })
    const lines = createInterface({ input: child.stderr })
    const first = await Promise.race([
      once(lines, "line", { signal: AbortSignal.timeout(15000) }),
      closed,
    ])
    const match = /^rooster ready (http:\/\/127\.0\.0\.1:\d+)$/.exec(first[0])
    assert.ok(match, "unexpected startup: " + first[0])
    const url = match[1]
    const browser = await chromium.launch({ channel: "chrome", headless: true })
    t.after(() => browser.close())
    const context = await browser.newContext()
    await context.addInitScript(() => {
      let value = ""
      Object.defineProperty(navigator, "clipboard", {
        value: {
          writeText: async (text: string) => {
            value = text
          },
          readText: async () => value,
        },
      })
    })
    const page = await context.newPage()
    page.setDefaultTimeout(6000)
    const errors: string[] = []
    page.on("pageerror", (err) => errors.push(err.message))
    page.on("response", (r) => {
      if (r.status() >= 400) errors.push(r.url() + " " + r.status())
    })
    await page.goto(url)
    const click = (name: string) =>
      page.getByRole("button", { name, exact: true }).first().click()
    await click("Agent 接入")
    await click("复制 Skill 全文")
    await page.getByText("已复制", { exact: true }).first().waitFor()
    const skill = await page.evaluate(() => navigator.clipboard.readText())
    if (!skill.includes("rooster")) throw Error("skill")
    await page.keyboard.press("Escape")
    await click("创建任务")
    await page.locator("#task-name").fill("UI check")
    await page.locator("#task-command").fill("printf 'ui-verified'")
    await click("保存任务")
    await click("运行一次")
    await page.getByText("成功", { exact: true }).first().click()
    await page.getByText("ui-verified", { exact: true }).first().waitFor()
    assert.deepEqual(errors, [])
  }
)

// 启动 npm --prefix gui run dev 后运行 node scripts/qa-conflict.cjs [轮数]。
// Playwright 默认用 Chromium，可设 BROWSER=webkit。全局安装时将 NODE_PATH 设为 npm root -g 的输出。
// CONFLICT_KIND 可选 Merge、Rebase、Stash，CONFLICT_URL 可指定生产构建的 /conflict。
// 用可控的 IPC 应答重放连点和异步写入,不访问实际仓库。
const assert = require("node:assert/strict");
const { chromium, webkit } = require("playwright");

function mockWindow(conflictKind) {
  const callbacks = [];
  const listeners = new Map();
  const files = ["a.txt", "b.txt", "c.txt"];
  const resolved = new Set();
  window.writes = [];
  window.finished = [];
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "conflict" } },
    transformCallback(fn) {
      return callbacks.push(fn) - 1;
    },
    async invoke(cmd, args) {
      switch (cmd) {
        case "get_settings":
          return {};
        case "plugin:event|listen":
          listeners.set(args.event, callbacks[args.handler]);
          return args.handler;
        case "plugin:window|set_title_bar_style":
          return;
        case "get_conflict_context":
          return { path: "/qa", initial_file: null };
        case "repo_conflict_state":
          return {
            kind: conflictKind === "Stash" ? "None" : conflictKind,
            autostash: conflictKind === "Stash" ? { label: "qa-stash" } : null,
            files: files
              .filter((p) => !resolved.has(p))
              .map((path) => ({ path, kind: "BothModified" })),
          };
        case "merge_regions_cmd":
          return [
            {
              kind: "Conflict",
              ours: ["left\n"],
              base: ["base\n"],
              theirs: ["right\n"],
            },
          ];
        case "resolve_conflict_take_side":
        case "resolve_conflict_file":
          window.writes.push([args.filePath, args.text ?? args.side]);
          if (cmd === "resolve_conflict_file") {
            await new Promise((resolve, reject) => {
              window.reply = (ok) =>
                ok ? resolve() : reject(new Error("写入失败"));
            });
          }
          resolved.add(args.filePath);
          return;
        case "plugin:dialog|message":
          return "Yes";
        case "continue_update_cmd":
        case "finish_stash_restore_cmd":
          window.finished.push([cmd, args.autostash]);
          return "Resolved";
        case "plugin:event|emit":
          window.finished.push([args.event, args.payload]);
          return;
        case "plugin:window|close":
          window.finished.push(cmd);
          return;
        default:
          throw new Error(cmd);
      }
    },
  };
  window.requestClose = () =>
    listeners.get("tauri://close-requested")({ preventDefault() {} });
}

async function run(page, kind) {
  const reversed = kind === "Rebase" || kind === "Stash";
  const left = reversed ? "right" : "left";
  const right = reversed ? "left" : "right";
  await page.goto(process.env.CONFLICT_URL || "http://localhost:1420/conflict");
  const rows = page.locator("button.cf-row");
  const done = page.locator("button.cf-row.done .cf-fn");
  const acceptYours = page.getByRole("button", { name: "接受您的更改" });
  await acceptYours.waitFor();
  await acceptYours.dblclick();
  await done.first().waitFor();
  assert.deepEqual(await done.allTextContents(), ["a.txt"]);
  await rows.nth(1).dblclick();
  await page.locator(".chev-l").click();
  assert.equal(await page.locator(".col-result .lt").innerText(), left);
  assert.equal(
    (await page.locator(".head-ours").innerText()).trim(),
    {
      Merge: "OURS · 本地",
      Rebase: "THEIRS · 本地提交",
      Stash: "THEIRS · 本地储藏",
    }[kind],
  );
  const write = page.locator(".me-primary");
  await write.click();
  await page.keyboard.press("Escape");
  await page.keyboard.press("2");
  await page.evaluate(() => window.requestClose());
  assert.equal(await page.locator(".btn-nav").isDisabled(), true);
  assert.equal(await page.locator(".chev-l.on").count(), 1);
  await page.evaluate(() => window.reply(false));
  await page.locator(".me-error").waitFor();
  await page.locator(".chev-r").click();
  assert.equal(await page.locator(".col-result .lt").innerText(), right);
  await write.dblclick();
  await page.keyboard.press("Escape");
  await page.evaluate(() => window.reply(true));
  await rows.first().waitFor();
  assert.deepEqual(await done.allTextContents(), ["a.txt", "b.txt"]);
  const finish = page.locator(".bottom-actions .btn-primary");
  assert.equal(await finish.isDisabled(), true);
  await rows.nth(2).click();
  await page.getByRole("button", { name: "接受他们的" }).dblclick();
  await page.locator(".cv-ok").waitFor();
  await finish.dblclick();
  await page.waitForFunction(() => window.finished.length >= 3);
  assert.deepEqual(await page.evaluate(() => window.writes), [
    ["a.txt", reversed ? "Theirs" : "Ours"],
    ["b.txt", left + "\n"],
    ["b.txt", right + "\n"],
    ["c.txt", reversed ? "Ours" : "Theirs"],
  ]);
  assert.deepEqual(await page.evaluate(() => window.finished), [
    kind === "Stash"
      ? ["finish_stash_restore_cmd", { label: "qa-stash" }]
      : ["continue_update_cmd", null],
    ["conflict-done", { path: "/qa", action: "resolved" }],
    "plugin:window|close",
  ]);
}

async function main() {
  const rounds = Number(process.argv[2] ?? 10);
  assert.ok(Number.isSafeInteger(rounds) && rounds > 0, "轮数必须为正整数");
  const engine = process.env.BROWSER || "chromium";
  const kind = process.env.CONFLICT_KIND || "Merge";
  assert.ok(["Merge", "Rebase", "Stash"].includes(kind), "未知冲突场景");
  assert.ok(["chromium", "webkit"].includes(engine), "未知浏览器");
  const browser = await { chromium, webkit }[engine].launch();
  try {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.setDefaultTimeout(5000);
    await page.addInitScript(mockWindow, kind);
    for (let i = 1; i <= rounds; i++) {
      await run(page, kind);
      assert.deepEqual(errors, []);
      if (i % 100 === 0 || i === rounds) {
        console.log(`${engine} ${kind} ${i}/${rounds} 轮通过`);
      }
    }
  } finally {
    await browser.close();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});

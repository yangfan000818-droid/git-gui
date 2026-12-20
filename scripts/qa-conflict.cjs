// 启动 npm --prefix gui run dev 后运行 node scripts/qa-conflict.cjs [轮数]。
// 需要 Playwright 和 Chromium。全局安装时将 NODE_PATH 设为 npm root -g 的输出。
// 用可控的 IPC 应答重放连点和异步写入,不访问实际仓库。
const assert = require("node:assert/strict");
const { chromium } = require("playwright");

function mockWindow() {
  const callbacks = [];
  const listeners = new Map();
  const files = ["a.txt", "b.txt", "c.txt"];
  const resolved = new Set();
  window.writes = [];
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
            kind: "Merge",
            autostash: null,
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
        default:
          throw new Error(cmd);
      }
    },
  };
  window.requestClose = () => listeners.get("tauri://close-requested")({});
}

async function run(page) {
  await page.goto(process.env.CONFLICT_URL || "http://localhost:1420/conflict");
  const rows = page.locator("button.cf-row");
  const done = page.locator("button.cf-row.done .cf-fn");
  await page.getByRole("button", { name: "接受您的更改" }).dblclick();
  await done.first().waitFor();
  assert.deepEqual(await done.allTextContents(), ["a.txt"]);
  await rows.nth(1).dblclick();
  await page.locator(".chev-l").click();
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
  await write.dblclick();
  await page.keyboard.press("Escape");
  await page.evaluate(() => window.reply(true));
  await rows.first().waitFor();
  assert.deepEqual(await done.allTextContents(), ["a.txt", "b.txt"]);
  assert.deepEqual(await page.evaluate(() => window.writes), [
    ["a.txt", "Ours"],
    ["b.txt", "left\n"],
    ["b.txt", "right\n"],
  ]);
  assert.equal(
    await page.locator(".bottom-actions .btn-primary").isDisabled(),
    true,
  );
}

async function main() {
  const rounds = Number(process.argv[2] ?? 10);
  assert.ok(Number.isSafeInteger(rounds) && rounds > 0, "轮数必须为正整数");
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.setDefaultTimeout(5000);
    await page.addInitScript(mockWindow);
    for (let i = 0; i < rounds; i++) {
      await run(page);
      assert.deepEqual(errors, []);
    }
    console.log(`冲突面板 ${rounds} 轮通过`);
  } finally {
    await browser.close();
  }
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});

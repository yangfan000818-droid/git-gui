// 运行 gui 开发服务器后用 node scripts/qa-changes.cjs [轮数]，支持 BROWSER=webkit 和 GUI_URL。
// Playwright 使用全局安装时可将 NODE_PATH 设为 npm root -g 的输出。
// 通过可控的 IPC 应答复现过期请求、确认期间的连点和跨仓切换。
const assert = require("node:assert/strict");
const { chromium, webkit } = require("playwright");

function mockWindow() {
  let callbackId = 0;
  const roots = ["one", "two"].map((name) => ({ name, path: "/qa/" + name }));
  const files = [
    { path: "dual.txt", state: "StagedAndModified" },
    { path: "file.txt", state: "Modified" },
    ...Array.from({ length: 301 }, (_, i) => ({
      path: "large/item" + i + ".txt",
      state: "Untracked",
    })),
  ];
  const diff = (path, content) => ({
    path,
    binary: false,
    header_raw: "",
    hunks: [
      {
        old_start: 1,
        new_start: 1,
        heading: "",
        lines: [{ kind: "Added", content }],
        raw: "+" + content,
      },
    ],
  });
  const qa = (window.qa = {
    calls: [],
    pending: [],
    pause: new Set(),
    version: 0,
  });
  qa.release = (index, fail = false) => {
    const { resolve, reject, value } = qa.pending[index];
    if (fail) reject(new Error("old request failed"));
    else resolve(value);
  };
  function reply(cmd, args) {
    switch (cmd) {
      case "plugin:event|listen":
        return args.handler;
      case "plugin:window|set_title_bar_style":
      case "plugin:updater|check":
      case "start_watch":
      case "add_recent_project":
      case "check_git":
        return;
      case "plugin:app|version":
        throw new Error("offline");
      case "get_settings":
        return {};
      case "get_last_project":
        return "/qa";
      case "discover_project":
        return { path: "/qa", roots, warnings: [] };
      case "repo_status":
        return {
          branch: "main",
          ahead: 0,
          behind: 0,
          submodules: [],
          integration: "None",
          conflicted: [],
          files: args.path === roots[0].path ? files : [],
        };
      case "repo_file_unstaged_diff":
        return diff(args.file, "work-" + qa.version);
      case "repo_file_staged_diff":
        return diff(args.file, "index");
      case "repo_file_history":
        return ["first", "second"].map((sha) => ({
          sha,
          full_sha: sha,
          message: sha,
          author: "qa",
          date: "today",
        }));
      case "repo_commit_file_diff":
        return diff(args.filePath, args.sha);
      case "repo_stashes":
        return [
          {
            reff: "stash@{0}",
            oid: "qa-stash",
            message: args.path,
            branch: "main",
          },
        ];
      case "plugin:dialog|message":
        return "Yes";
      case "repo_stash_drop":
        return { kind: "RestoreStash" };
      case "repo_discard":
        return null;
      case "repo_commit_message":
        return "old message";
      case "repo_precommit_check":
        return { warnings: [] };
      case "repo_commit":
        return "committed";
      default:
        throw new Error(cmd);
    }
  }
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" } },
    transformCallback() {
      return ++callbackId;
    },
    async invoke(cmd, args) {
      qa.calls.push({ cmd, args });
      const value = reply(cmd, args);
      if (!qa.pause.has(cmd)) return value;
      return new Promise((resolve, reject) =>
        qa.pending.push({ resolve, reject, value }),
      );
    },
  };
}

async function run(page, round) {
  await page.goto(process.env.GUI_URL || "http://localhost:1420");
  const row = page
    .locator(".file-row")
    .filter({ has: page.getByText("dual.txt", { exact: true }) });
  const refresh = page.locator(".btn-refresh");
  const pause = (cmd) =>
    page.evaluate((name) => {
      window.qa.pause.clear();
      window.qa.pause.add(name);
      window.qa.pending = [];
    }, cmd);
  const release = (index, fail = false) =>
    page.evaluate(([i, f]) => window.qa.release(i, f), [index, fail]);
  const wait = (n) =>
    page.waitForFunction((count) => window.qa.pending.length >= count, n);
  const calls = (cmd) =>
    page.evaluate(
      (name) =>
        window.qa.calls.filter((c) => c.cmd === name).map((c) => c.args),
      cmd,
    );

  // 同一文件部分暂存，刷新后仍应展示原侧并保留行选择。
  const diff = page.locator(".diff-view .line-content");
  await row.last().click();
  assert.equal(await diff.textContent(), "index");
  await page.locator(".diff-view .line-selectable").click();
  await refresh.click();
  assert.equal(await diff.textContent(), "index");
  assert.equal(await page.locator(".line-selected").count(), 1);

  // 两个请求逆序返回，旧请求交替成功和失败。
  await pause("repo_file_unstaged_diff");
  await row.first().click();
  await wait(1);
  await page.evaluate(() => window.qa.version++);
  await refresh.click();
  await wait(2);
  await release(1);
  await diff.waitFor();
  assert.equal(await diff.textContent(), "work-1");
  await release(0, round % 2 === 1);
  assert.deepEqual(await diff.allTextContents(), ["work-1"]);
  assert.equal(await page.locator("pre.error").count(), 0);
  await pause("repo_commit_file_diff");
  await row.first().click();
  await page.getByTitle("查看文件历史").click();
  const history = page.getByRole("dialog", { name: "文件历史" });
  const commits = history.locator(".commit-row");
  await commits.first().click();
  await commits.last().click();
  await wait(2);
  await release(1);
  await history.locator(".line-content").waitFor();
  await release(0, round % 2 === 1);
  assert.equal(
    await history.locator(".selected .commit-sha").textContent(),
    "second",
  );
  assert.deepEqual(await history.locator(".line-content").allTextContents(), [
    "second",
  ]);
  await history.getByLabel("关闭").click();

  await page.locator(".dir-row").first().click();
  await page.locator(".dir-more").click();
  assert.equal(await page.locator(".dir-more").count(), 0);
  assert.equal(await page.locator(".file-row").count(), 304);
  await page.locator(".dir-row").first().click();

  await pause("plugin:dialog|message");
  await page.getByTitle("更多操作", { exact: false }).click();
  await page.getByRole("menuitem", { name: "Stash" }).click();
  await page.locator(".sv-drop").dblclick();
  await wait(1);
  const picker = page.locator(".sv-root-select");
  assert.equal(await picker.isDisabled(), true);
  await page.keyboard.press("Escape");
  assert.equal(await page.locator(".sv-panel").count(), 1);
  assert.equal((await calls("plugin:dialog|message")).length, 1);
  await release(0);
  await page.locator(".sv-close:enabled").click();
  assert.deepEqual(await calls("repo_stash_drop"), [
    { path: "/qa/one", reff: "stash@{0}", oid: "qa-stash" },
  ]);

  await pause("plugin:dialog|message");
  await row.first().hover();
  await row.first().locator(".discard").dblclick();
  await wait(1);
  assert.equal(await refresh.isDisabled(), true);
  assert.equal(await page.evaluate(() => window.qa.pending.length), 1);
  await release(0);
  await page.locator(".btn-refresh:enabled").waitFor();

  // 取消并重新进入 amend，迟到的提交信息不能覆盖新输入。
  const toggle = page.locator(".amend-toggle input");
  const message = page.locator(".commit-area textarea");
  await message.fill("draft");
  await pause("repo_commit_message");
  await toggle.check();
  await wait(1);
  await toggle.uncheck();
  assert.equal(await message.inputValue(), "draft");
  await toggle.check();
  await wait(2);
  await message.fill("edited");
  await release(1);
  await release(0, round % 2 === 1);
  assert.equal(await message.inputValue(), "edited");
  await pause("repo_precommit_check");
  const submit = page.locator(".btn-commit");
  await submit.dblclick();
  await wait(1);
  const requests = await calls("repo_precommit_check");
  assert.equal(requests.length, 1);
  assert.equal(await submit.isDisabled(), true);
  await release(0);
  await page.locator(".commit-ok").waitFor();
  assert.deepEqual(await calls("repo_commit"), [
    { path: "/qa/one", message: "edited", amend: true },
  ]);
  assert.equal(await message.inputValue(), "draft");
}

async function main() {
  const engine = process.env.BROWSER || "chromium";
  const rounds = Number(process.argv[2] || 10);
  assert.ok(
    ["chromium", "webkit"].includes(engine) &&
      Number.isSafeInteger(rounds) &&
      rounds > 0,
  );
  const browser = await { chromium, webkit }[engine].launch();
  const page = await browser.newPage({
    viewport: { width: 1350, height: 900 },
  });
  const errors = [];
  page.on("pageerror", (err) => errors.push(err.message));
  page.setDefaultTimeout(5000);
  try {
    await page.addInitScript(mockWindow);

    for (let i = 0; i < rounds; i++) {
      await run(page, i);

      assert.deepEqual(errors, []);
      if ((i + 1) % 50 === 0 || i + 1 === rounds)
        console.log(engine, i + 1, "rounds passed");
    }
  } catch (err) {
    console.error(errors, (await page.locator("body").innerText()).slice(-600));
    throw err;
  } finally {
    await browser.close();
  }
}
main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});

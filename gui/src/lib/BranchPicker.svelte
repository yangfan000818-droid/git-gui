<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { ask, message } from "@tauri-apps/plugin-dialog";
  import { tick } from "svelte";

  interface BranchInfo {
    name: string;
    is_current: boolean;
    upstream: string | null;
    ahead: number;
    behind: number;
    is_remote: boolean;
  }

  // 合并/变基到当前分支需要的类型
  interface StashRef {
    label: string;
  }
  interface UpdateOptions {
    strategy: "Merge" | "Rebase";
    ignore_whitespace: boolean;
    recurse_submodules: boolean;
  }
  // UpdateOutcome: externally tagged
  type UpdateOutcome =
    | "AlreadyUpToDate"
    | "Resolved"
    | { FastForwarded: { commits: number } }
    | { Integrated: { commits: number; strategy: "Merge" | "Rebase" } }
    | { Conflicted: { files: string[]; autostash: StashRef | null } }
    | { StashRestoreConflict: { files: string[] } }
    | { SubmoduleSyncFailed: { error: string } };

  // Show Diff with Working Tree:选定分支与工作区差异(只读,交给 +page 用 DiffView 展示)
  type LineKind = "Context" | "Added" | "Removed";
  interface DiffLine {
    kind: LineKind;
    content: string;
  }
  interface Hunk {
    old_start: number;
    new_start: number;
    heading: string;
    lines: DiffLine[];
    raw: string;
  }
  interface FileDiff {
    path: string;
    binary: boolean;
    hunks: Hunk[];
    header_raw: string;
  }

  // Compare with Current:选定分支与当前 HEAD 的双向独有提交
  interface LogEntry {
    sha: string;
    full_sha: string;
    message: string;
    author: string;
    date: string;
  }

  // smart checkout 结果(externally tagged)
  type SwitchOutcome = "Switched" | { StashConflict: { files: string[] } };

  interface Props {
    repoPath: string;
    onClose: () => void;
    onSwitched: () => void;
    onConflict?: (details: {
      repoPath: string;
      files: string[];
      autostash: StashRef | null;
    }) => void;
    onShowDiff?: (details: { branch: string; files: FileDiff[] }) => void;
    onCompare?: (details: {
      repoPath: string;
      branch: string;
      branchRef: string;
      isRemote: boolean;
      incoming: LogEntry[];
      outgoing: LogEntry[];
    }) => void;
    // 合并/变基等操作结果提示(由 +page 弹 Toast)。
    onNotice?: (message: string, kind?: "success" | "info") => void;
    // 危险操作完成后上抛撤销凭据(由 +page 出带「撤销」按钮的 toast)。
    onUndoable?: (repoPath: string, message: string, action: unknown) => void;
  }

  let {
    repoPath,
    onClose,
    onSwitched,
    onConflict,
    onShowDiff,
    onCompare,
    onNotice,
    onUndoable,
  }: Props = $props();

  let panelEl = $state<HTMLElement | null>(null);
  // 用户全局设置:合并/变基是否忽略空白改动(读取失败回退 true)。
  let ignoreWhitespace = $state(true);

  let branches = $state<BranchInfo[]>([]);
  let remoteBranches = $state<BranchInfo[]>([]);
  let loading = $state(true);
  let error = $state("");
  let switching = $state(false);
  let fetching = $state(false);
  let busy = $derived(switching || fetching);

  // 新建分支("" = 从当前 HEAD;否则从所选分支 = New Branch from Selected)
  let newBranchName = $state("");
  let newBranchStart = $state("");

  // 重命名分支(null = 没有在重命名)
  let renamingBranch = $state<string | null>(null);
  let renameValue = $state("");

  // 菜单和比较操作均使用完整引用，区分同名本地分支、远程分支和标签。
  let openMenu = $state<string | null>(null);

  // 分支搜索(纯前端过滤,本地/远程分别 filter;空搜索显示全部)。
  let search = $state("");
  let filteredLocal = $derived.by(() => {
    const q = search.trim().toLowerCase();
    return q === ""
      ? branches
      : branches.filter((b) => b.name.toLowerCase().includes(q));
  });
  let filteredRemote = $derived.by(() => {
    const q = search.trim().toLowerCase();
    return q === ""
      ? remoteBranches
      : remoteBranches.filter((b) => b.name.toLowerCase().includes(q));
  });

  // ── 最近分支 + 收藏(纯前端 localStorage,per repoPath;对标 WebStorm) ──
  const RECENT_KEY = "git-gui:recent-branches";
  const FAVORITE_KEY = "git-gui:favorite-branches";
  function loadMap(key: string): Record<string, string[]> {
    try {
      return JSON.parse(localStorage.getItem(key) ?? "{}");
    } catch {
      return {};
    }
  }
  function saveMap(key: string, map: Record<string, string[]>) {
    try {
      localStorage.setItem(key, JSON.stringify(map));
    } catch {
      // localStorage 不可用时静默。
    }
  }
  let recentBranches = $state<string[]>([]);
  let favoriteBranches = $state<string[]>([]);
  // 切换成功后记录到最近(新的在前,去重,最多 5)。
  function recordSwitch(name: string) {
    const m = loadMap(RECENT_KEY);
    const ref = "refs/heads/" + name;
    m[repoPath] = [ref, ...recentBranches.filter((n) => n !== ref)].slice(0, 5);
    saveMap(RECENT_KEY, m);
    recentBranches = m[repoPath];
  }
  function toggleFavorite(branch: BranchInfo) {
    const name = branchRef(branch);
    const m = loadMap(FAVORITE_KEY);
    const cur = favoriteBranches;
    m[repoPath] = cur.includes(name)
      ? cur.filter((n) => n !== name)
      : [...cur, name];
    saveMap(FAVORITE_KEY, m);
    favoriteBranches = m[repoPath];
  }
  // 旧版只保存显示名，同名时沿用原来的本地优先规则。新收藏用完整引用。
  function savedRef(name: string) {
    if (name.startsWith("refs/heads/") || name.startsWith("refs/remotes/"))
      return name;
    return branches.some((b) => b.name === name)
      ? "refs/heads/" + name
      : "refs/remotes/" + name;
  }

  function quickItems(refs: string[]) {
    const q = search.trim().toLowerCase();
    const all = [...branches, ...remoteBranches];
    return refs.flatMap((ref) => {
      const branch = all.find((b) => branchRef(b) === ref);
      return branch && branch.name.toLowerCase().includes(q) ? [branch] : [];
    });
  }
  let recentItems = $derived(quickItems(recentBranches));
  let favoriteItems = $derived(quickItems(favoriteBranches));

  function quickSwitch(branch: BranchInfo) {
    if (branch.is_remote) void checkoutRemote(branch.name);
    else void switchTo(branch.name);
  }

  function branchRef(branch: BranchInfo) {
    return (branch.is_remote ? "refs/remotes/" : "refs/heads/") + branch.name;
  }

  function toggleMenu(branch: BranchInfo) {
    const ref = branchRef(branch);
    openMenu = openMenu === ref ? null : ref;
    if (openMenu !== null) {
      // 展开后把菜单滚进可视区域,避免面板底部菜单被裁切。
      void tick().then(() => {
        panelEl
          ?.querySelector<HTMLElement>(".bp-menu")
          ?.scrollIntoView({ block: "nearest", behavior: "smooth" });
      });
    }
  }

  async function load() {
    loading = true;
    error = "";
    try {
      try {
        const s = await invoke<{ ignore_whitespace: boolean }>("get_settings");
        ignoreWhitespace = s.ignore_whitespace;
      } catch {
        ignoreWhitespace = true;
      }
      branches = await invoke<BranchInfo[]>("repo_branches", {
        path: repoPath,
      });
      remoteBranches = await invoke<BranchInfo[]>("repo_remote_branches", {
        path: repoPath,
      });
      // 载入最近/收藏;main/master 自动收藏(对标 WebStorm)。
      recentBranches = [
        ...new Set((loadMap(RECENT_KEY)[repoPath] ?? []).map(savedRef)),
      ];
      const favRaw = loadMap(FAVORITE_KEY)[repoPath] ?? [];
      const auto = branches
        .filter((b) => b.name === "main" || b.name === "master")
        .map(branchRef);
      const fav = [...new Set([...auto, ...favRaw.map(savedRef)])];
      if (fav.length !== favRaw.length) {
        const m = loadMap(FAVORITE_KEY);
        m[repoPath] = fav;
        saveMap(FAVORITE_KEY, m);
      }
      favoriteBranches = fav;
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  async function doFetch() {
    if (busy || loading) return;
    openMenu = null;
    fetching = true;
    error = "";
    try {
      await invoke("repo_fetch", { path: repoPath });
      await load();
    } catch (e) {
      error = String(e);
    } finally {
      fetching = false;
    }
  }

  async function checkoutRemote(remoteBranch: string) {
    switching = true;
    error = "";
    try {
      await invoke("repo_checkout_remote", {
        path: repoPath,
        remoteBranch,
      });
      recordSwitch(remoteBranch.slice(remoteBranch.indexOf("/") + 1));
      onSwitched();
      onClose();
    } catch (e) {
      const msg = String(e);
      // 工作区脏被拒 → 提供 smart checkout(对标 WebStorm:检出被挡时才提示)
      if (
        msg.includes("未提交改动") &&
        (await ask(
          `工作区有未提交改动。暂存后检出远程分支 "${remoteBranch}"(smart checkout)?\n改动会在检出后自动贴回新分支。`,
          { title: "Smart Checkout" },
        ))
      ) {
        await smartCheckoutRemote(remoteBranch);
        return;
      }
      error = msg;
    } finally {
      switching = false;
    }
  }

  // smart checkout 远程分支:自动 stash → checkout -b --track → 贴回;贴回冲突时提示去改动列表解决。
  async function smartCheckoutRemote(remoteBranch: string) {
    switching = true;
    error = "";
    try {
      const r = await invoke<SwitchOutcome>("repo_checkout_remote_autostash", {
        path: repoPath,
        remoteBranch,
      });
      if (typeof r === "object" && "StashConflict" in r) {
        await message(
          `已暂存改动并检出 "${remoteBranch}",但贴回时有冲突。\n请在改动列表中解决冲突;原改动仍保留在 stash 中。`,
          { title: "贴回有冲突", kind: "warning" },
        );
      }
      onSwitched();
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  function mergeOptions(strategy: "Merge" | "Rebase"): UpdateOptions {
    return {
      strategy,
      ignore_whitespace: ignoreWhitespace,
      recurse_submodules: false,
    };
  }

  function outcomeVariant(o: UpdateOutcome): string {
    if (typeof o === "string") return o;
    return Object.keys(o)[0];
  }
  function outcomeData<T>(o: UpdateOutcome, key: string): T | undefined {
    if (typeof o === "string") return undefined;
    return (o as unknown as Record<string, T>)[key];
  }

  // 把 merge/rebase 的终态映射为清晰中文提示(operation 区分合并/变基方向)。
  function noticeForOutcome(
    o: UpdateOutcome,
    name: string,
    operation: "merge" | "rebase",
  ): { message: string; kind: "success" | "info" } {
    const variant = outcomeVariant(o);
    if (variant === "AlreadyUpToDate") {
      return {
        message: `已是最新，无需${operation === "merge" ? "合并" : "变基"}`,
        kind: "info",
      };
    }
    if (variant === "FastForwarded") {
      const d = outcomeData<{ commits: number }>(o, "FastForwarded")!;
      return {
        message:
          operation === "merge"
            ? `已将 ${name} 合并到当前分支（快进 ${d.commits} 个提交）`
            : `已将当前分支变基到 ${name}（快进 ${d.commits} 个提交）`,
        kind: "success",
      };
    }
    if (variant === "Integrated") {
      const d = outcomeData<{
        commits: number;
        strategy: "Merge" | "Rebase";
      }>(o, "Integrated")!;
      if (operation === "rebase" || d.strategy === "Rebase") {
        return {
          message: `已将当前分支变基到 ${name}（重放 ${d.commits} 个提交）`,
          kind: "success",
        };
      }
      return {
        message: `已将 ${name} 合并到当前分支（合并 ${d.commits} 个提交）`,
        kind: "success",
      };
    }
    // Resolved
    return {
      message:
        operation === "merge"
          ? `已将 ${name} 合并到当前分支`
          : `已将当前分支变基到 ${name}`,
      kind: "success",
    };
  }

  async function mergeInto(branch: BranchInfo, noFf = false) {
    switching = true;
    error = "";
    try {
      const r = await invoke<UpdateOutcome>("repo_merge_branch", {
        path: repoPath,
        branch: branchRef(branch),
        options: mergeOptions("Merge"),
        noFf,
      });
      const variant = outcomeVariant(r);
      if (variant === "Conflicted") {
        const d = outcomeData<{ files: string[]; autostash: StashRef | null }>(
          r,
          "Conflicted",
        )!;
        onConflict?.({ repoPath, files: d.files, autostash: d.autostash });
        onClose();
        return;
      }
      if (variant === "StashRestoreConflict") {
        const d = outcomeData<{ files: string[] }>(r, "StashRestoreConflict")!;
        onConflict?.({ repoPath, files: d.files, autostash: null });
        onClose();
        return;
      }
      if (variant === "SubmoduleSyncFailed") {
        const d = outcomeData<{ error: string }>(r, "SubmoduleSyncFailed")!;
        onSwitched();
        error = `合并已完成，但子仓库同步失败：${d.error}`;
        return;
      }
      const notice = noticeForOutcome(r, branch.name, "merge");
      onNotice?.(notice.message, notice.kind);
      onSwitched();
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function rebaseOnto(branch: BranchInfo) {
    switching = true;
    error = "";
    try {
      const r = await invoke<UpdateOutcome>("repo_rebase_branch", {
        path: repoPath,
        branch: branchRef(branch),
        options: mergeOptions("Rebase"),
      });
      const variant = outcomeVariant(r);
      if (variant === "Conflicted") {
        const d = outcomeData<{ files: string[]; autostash: StashRef | null }>(
          r,
          "Conflicted",
        )!;
        onConflict?.({ repoPath, files: d.files, autostash: d.autostash });
        onClose();
        return;
      }
      if (variant === "StashRestoreConflict") {
        const d = outcomeData<{ files: string[] }>(r, "StashRestoreConflict")!;
        onConflict?.({ repoPath, files: d.files, autostash: null });
        onClose();
        return;
      }
      if (variant === "SubmoduleSyncFailed") {
        const d = outcomeData<{ error: string }>(r, "SubmoduleSyncFailed")!;
        onSwitched();
        error = `变基已完成，但子仓库同步失败：${d.error}`;
        return;
      }
      const notice = noticeForOutcome(r, branch.name, "rebase");
      onNotice?.(notice.message, notice.kind);
      onSwitched();
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function showDiff(branch: BranchInfo) {
    switching = true;
    error = "";
    try {
      const files = await invoke<FileDiff[]>("repo_diff_with_workdir", {
        path: repoPath,
        rev: branchRef(branch),
      });
      onShowDiff?.({ branch: branch.name, files });
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function compareWith(branch: BranchInfo) {
    switching = true;
    error = "";
    try {
      const cmp = await invoke<{ incoming: LogEntry[]; outgoing: LogEntry[] }>(
        "repo_compare_commits",
        { path: repoPath, other: branchRef(branch) },
      );
      onCompare?.({
        repoPath,
        branch: branch.name,
        branchRef: branchRef(branch),
        isRemote: branch.is_remote,
        incoming: cmp.incoming,
        outgoing: cmp.outgoing,
      });
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function switchTo(name: string) {
    switching = true;
    error = "";
    try {
      await invoke("repo_switch_branch", { path: repoPath, name });
      recordSwitch(name);
      onSwitched();
      onClose();
    } catch (e) {
      const msg = String(e);
      // 工作区脏被拒 → 提供 smart checkout(对标 WebStorm:切换被挡时才提示)
      if (
        msg.includes("未提交改动") &&
        (await ask(
          `工作区有未提交改动。暂存后切换到 "${name}"(smart checkout)?\n改动会在切换后自动贴回新分支。`,
          { title: "Smart Checkout" },
        ))
      ) {
        await smartSwitch(name);
        return;
      }
      error = msg;
    } finally {
      switching = false;
    }
  }

  // smart checkout:自动 stash → checkout → 贴回;贴回冲突时提示去改动列表解决。
  async function smartSwitch(name: string) {
    switching = true;
    error = "";
    try {
      const r = await invoke<SwitchOutcome>("repo_switch_branch_autostash", {
        path: repoPath,
        name,
      });
      if (typeof r === "object" && "StashConflict" in r) {
        await message(
          `已暂存改动并切换到 "${name}",但贴回时有冲突。\n请在改动列表中解决冲突;原改动仍保留在 stash 中。`,
          { title: "贴回有冲突", kind: "warning" },
        );
      }
      onSwitched();
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function createAndSwitch() {
    const name = newBranchName.trim();
    if (loading || busy || !name) return;
    switching = true;
    error = "";
    try {
      await invoke("repo_create_branch", {
        path: repoPath,
        name,
        startPoint: newBranchStart || null,
        switch: true,
      });
      recordSwitch(name);
      newBranchName = "";
      onSwitched();
      onClose();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  async function deleteBranch(name: string) {
    if (busy) return;
    switching = true;
    error = "";
    try {
      if (
        !(await ask(
          `确定删除分支 "${name}"?（仅安全删除：已合并 + 非当前分支）`,
          {
            title: "删除分支",
            kind: "warning",
          },
        ))
      )
        return;
      const undo = await invoke("repo_delete_branch", { path: repoPath, name });
      await load();
      onUndoable?.(repoPath, `已删除分支 ${name}`, undo);
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  // 删除远程分支:从远程分支名按第一个 `/` 拆出 remote / branch(如
  // origin/feature/x → origin + feature/x),二次确认后 git push --delete。
  async function deleteRemoteBranch(remoteBranch: string) {
    const idx = remoteBranch.indexOf("/");
    if (idx < 0) return;
    const remote = remoteBranch.slice(0, idx);
    const branch = remoteBranch.slice(idx + 1);
    if (busy) return;
    switching = true;
    error = "";
    try {
      if (
        !(await ask(
          `确定删除远程分支 "${remoteBranch}"?\n这将在远程执行 git push ${remote} --delete ${branch},不可恢复。`,
          {
            title: "删除远程分支",
            kind: "warning",
          },
        ))
      )
        return;
      await invoke("repo_delete_remote_branch", {
        path: repoPath,
        remote,
        branch,
      });
      await load();
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }

  // 复制分支名到剪贴板(参考 HistoryView copySha;远程分支复制完整名)。
  async function copyBranch(name: string) {
    openMenu = null;
    try {
      await navigator.clipboard.writeText(name);
    } catch {
      // 剪贴板失败静默(webview 权限/焦点问题)。
    }
  }

  function startRename(name: string) {
    renamingBranch = name;
    renameValue = name;
    error = "";
    openMenu = null;
  }
  function cancelRename() {
    renamingBranch = null;
  }
  async function confirmRename() {
    if (busy) return;
    const oldName = renamingBranch;
    const newName = renameValue.trim();
    if (!oldName || !newName || newName === oldName) {
      cancelRename();
      return;
    }
    switching = true;
    error = "";
    try {
      await invoke("repo_rename_branch", { path: repoPath, oldName, newName });
      renamingBranch = null;
      await load();
      onSwitched(); // 重命名当前分支会改主仓显示的分支名,刷新外部
    } catch (e) {
      error = String(e);
    } finally {
      switching = false;
    }
  }
  function handleRenameKeydown(e: KeyboardEvent) {
    if (e.key === "Enter") confirmRename();
    else if (e.key === "Escape") {
      e.stopPropagation();
      cancelRename();
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === "Escape" && !busy) {
      // 先收菜单,再关面板
      if (openMenu !== null) openMenu = null;
      else onClose();
    }
  }

  function handleNewKeydown(e: KeyboardEvent) {
    if (e.key === "Enter") createAndSwitch();
  }

  $effect(() => {
    load();
  });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div
  class="bp-overlay"
  role="dialog"
  aria-modal="true"
  tabindex="-1"
  onclick={() => !busy && onClose()}
  onkeydown={handleKeydown}
>
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="bp-panel"
    bind:this={panelEl}
    onclick={(e) => e.stopPropagation()}
  >
    <div class="bp-header">
      <h3>分支</h3>
      <button
        class="bp-fetch"
        disabled={loading || busy}
        onclick={doFetch}
        title="git fetch --prune,刷新远程分支"
      >
        {fetching ? "拉取中…" : "⟳ Fetch"}
      </button>
      <button
        class="bp-close"
        disabled={busy}
        onclick={onClose}
        aria-label="关闭">×</button
      >
    </div>

    {#if error}
      <div class="bp-error">{error}</div>
    {/if}

    <!-- 新建分支(可选起点 = New Branch from Selected) -->
    <div class="bp-create">
      <input
        class="bp-input"
        type="text"
        bind:value={newBranchName}
        placeholder="+ 新建分支名称"
        disabled={busy}
        onkeydown={handleNewKeydown}
      />
      <select
        class="bp-start"
        bind:value={newBranchStart}
        disabled={busy}
        title="新分支起点"
      >
        <option value="">起点:当前 HEAD</option>
        {#each branches as b}
          <option value={branchRef(b)}>起点:{b.name}</option>
        {/each}
      </select>
      <button
        class="bp-create-btn"
        disabled={loading || busy || !newBranchName.trim()}
        onclick={createAndSwitch}
      >
        新建并切换
      </button>
    </div>

    {#if loading}
      <p class="bp-muted">加载中…</p>
    {:else}
      <input
        class="bp-search"
        type="text"
        bind:value={search}
        placeholder="搜索分支..."
        disabled={busy}
      />
      {#if recentItems.length > 0}
        <p class="bp-group-label">最近</p>
        <ul class="bp-list bp-quick-list">
          {#each recentItems as b (branchRef(b))}
            <li class="bp-item">
              <button
                class="bp-btn bp-quick"
                disabled={busy}
                onclick={() => quickSwitch(b)}
              >
                <span class="bp-name" title={b.name}>{b.name}</span>
                {#if b.is_remote}<span class="bp-checkout">检出</span>{/if}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
      {#if favoriteItems.length > 0}
        <p class="bp-group-label">收藏</p>
        <ul class="bp-list bp-quick-list">
          {#each favoriteItems as b (branchRef(b))}
            <li class="bp-item">
              <button
                class="bp-btn bp-quick"
                disabled={busy}
                onclick={() => quickSwitch(b)}
              >
                <span class="bp-name" title={b.name}>{b.name}</span>
                {#if b.is_remote}<span class="bp-checkout">检出</span>{/if}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
      <p class="bp-group-label">本地分支</p>
      {#if branches.length === 0}
        <p class="bp-muted">没有本地分支</p>
      {:else if filteredLocal.length === 0}
        <p class="bp-muted">无匹配的本地分支</p>
      {:else}
        <ul class="bp-list">
          {#each filteredLocal as b}
            <li class="bp-item" class:bp-current={b.is_current}>
              {#if renamingBranch === b.name}
                <div class="bp-row">
                  <!-- svelte-ignore a11y_autofocus -->
                  <input
                    class="bp-rename-input"
                    type="text"
                    bind:value={renameValue}
                    disabled={busy}
                    onkeydown={handleRenameKeydown}
                    autofocus
                  />
                  <button
                    class="bp-rename-ok"
                    disabled={busy || !renameValue.trim()}
                    onclick={confirmRename}
                    aria-label="确认重命名">✓</button
                  >
                  <button
                    class="bp-rename-cancel"
                    disabled={busy}
                    onclick={cancelRename}
                    aria-label="取消重命名">×</button
                  >
                </div>
              {:else}
                <div class="bp-row">
                  <button
                    class="bp-btn"
                    disabled={busy || b.is_current}
                    onclick={() => switchTo(b.name)}
                  >
                    <span class="bp-name" title={b.name}>{b.name}</span>
                    {#if b.is_current}
                      <span class="bp-check">✓</span>
                    {/if}
                    {#if b.upstream}
                      <span class="bp-upstream" title={b.upstream}
                        >{b.upstream}</span
                      >
                    {/if}
                    <span class="bp-stats">
                      {#if b.ahead > 0}<span class="badge ahead"
                          >↑{b.ahead}</span
                        >{/if}
                      {#if b.behind > 0}<span class="badge behind"
                          >↓{b.behind}</span
                        >{/if}
                    </span>
                  </button>
                  <button
                    class="bp-more"
                    disabled={busy}
                    onclick={() => toggleMenu(b)}
                    aria-haspopup="true"
                    aria-expanded={openMenu === branchRef(b)}
                    aria-label="更多操作 {b.name}"
                    title="更多操作">⋯</button
                  >
                  <button
                    class="bp-fav"
                    class:bp-fav-on={favoriteBranches.includes(branchRef(b))}
                    disabled={busy}
                    onclick={() => toggleFavorite(b)}
                    aria-label={favoriteBranches.includes(branchRef(b))
                      ? "取消收藏"
                      : "收藏"}
                    title={favoriteBranches.includes(branchRef(b))
                      ? "取消收藏"
                      : "收藏"}
                    >{favoriteBranches.includes(branchRef(b))
                      ? "★"
                      : "☆"}</button
                  >
                </div>
                {#if !busy && openMenu === branchRef(b)}
                  <div class="bp-menu">
                    <button
                      class="bp-menu-item"
                      onclick={() => startRename(b.name)}>重命名…</button
                    >
                    <button
                      class="bp-menu-item"
                      onclick={() => copyBranch(b.name)}>复制分支名</button
                    >
                    {#if !b.is_current}
                      <button
                        class="bp-menu-item"
                        onclick={() => {
                          openMenu = null;
                          mergeInto(b);
                        }}>将「{b.name}」合并到当前</button
                      >
                      <button
                        class="bp-menu-item"
                        onclick={() => {
                          openMenu = null;
                          mergeInto(b, true);
                        }}>合并到当前（--no-ff 保留分支记录）</button
                      >
                      <button
                        class="bp-menu-item"
                        onclick={() => {
                          openMenu = null;
                          rebaseOnto(b);
                        }}>将当前分支变基到「{b.name}」</button
                      >
                      <button
                        class="bp-menu-item"
                        onclick={() => {
                          openMenu = null;
                          showDiff(b);
                        }}>与工作区比较</button
                      >
                      <button
                        class="bp-menu-item"
                        onclick={() => {
                          openMenu = null;
                          compareWith(b);
                        }}>与当前分支比较</button
                      >
                      <button
                        class="bp-menu-item bp-menu-danger"
                        onclick={() => {
                          openMenu = null;
                          deleteBranch(b.name);
                        }}>删除分支</button
                      >
                    {/if}
                  </div>
                {/if}
              {/if}
            </li>
          {/each}
        </ul>
      {/if}

      {#if filteredRemote.length > 0}
        <p class="bp-group-label">远程分支</p>
        <ul class="bp-list">
          {#each filteredRemote as b}
            <li class="bp-item">
              <div class="bp-row">
                <button
                  class="bp-btn"
                  disabled={busy}
                  onclick={() => checkoutRemote(b.name)}
                  title="检出为本地跟踪分支"
                >
                  <span class="bp-name" title={b.name}>{b.name}</span>
                  <span class="bp-checkout">检出</span>
                </button>
                <button
                  class="bp-more"
                  disabled={busy}
                  onclick={() => toggleMenu(b)}
                  aria-haspopup="true"
                  aria-expanded={openMenu === branchRef(b)}
                  aria-label="更多操作 {b.name}"
                  title="更多操作">⋯</button
                >
                <button
                  class="bp-fav"
                  class:bp-fav-on={favoriteBranches.includes(branchRef(b))}
                  disabled={busy}
                  onclick={() => toggleFavorite(b)}
                  aria-label={favoriteBranches.includes(branchRef(b))
                    ? "取消收藏"
                    : "收藏"}
                  title={favoriteBranches.includes(branchRef(b))
                    ? "取消收藏"
                    : "收藏"}
                  >{favoriteBranches.includes(branchRef(b)) ? "★" : "☆"}</button
                >
              </div>
              {#if !busy && openMenu === branchRef(b)}
                <div class="bp-menu">
                  <button
                    class="bp-menu-item"
                    onclick={() => copyBranch(b.name)}>复制分支名</button
                  >
                  <button
                    class="bp-menu-item"
                    onclick={() => {
                      openMenu = null;
                      mergeInto(b);
                    }}>将「{b.name}」合并到当前</button
                  >
                  <button
                    class="bp-menu-item"
                    onclick={() => {
                      openMenu = null;
                      mergeInto(b, true);
                    }}>合并到当前（--no-ff 保留分支记录）</button
                  >
                  <button
                    class="bp-menu-item"
                    onclick={() => {
                      openMenu = null;
                      rebaseOnto(b);
                    }}>将当前分支变基到「{b.name}」</button
                  >
                  <button
                    class="bp-menu-item"
                    onclick={() => {
                      openMenu = null;
                      showDiff(b);
                    }}>与工作区比较</button
                  >
                  <button
                    class="bp-menu-item"
                    onclick={() => {
                      openMenu = null;
                      compareWith(b);
                    }}>与当前分支比较</button
                  >
                  <button
                    class="bp-menu-item bp-menu-danger"
                    onclick={() => {
                      openMenu = null;
                      deleteRemoteBranch(b.name);
                    }}>删除远程分支</button
                  >
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
</div>

<style>
  .bp-overlay {
    position: fixed;
    top: 0;
    left: 0;
    right: 0;
    bottom: 0;
    background: rgba(0, 0, 0, 0.75);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .bp-panel {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    width: 400px;
    max-width: 92%;
    max-height: 80%;
    overflow-y: auto;
  }
  .bp-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 14px 18px 10px;
  }
  .bp-header h3 {
    font-size: 15px;
    font-weight: 600;
    color: var(--text-primary);
    margin: 0;
  }
  .bp-fetch {
    margin-left: auto;
    margin-right: 8px;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 9px;
    white-space: nowrap;
  }
  .bp-fetch:hover:not(:disabled) {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .bp-fetch:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .bp-search {
    margin: 8px 14px 4px;
    padding: 6px 10px;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    width: calc(100% - 28px);
    box-sizing: border-box;
  }
  .bp-search:focus {
    outline: none;
    border-color: var(--accent-neon);
  }
  .bp-search::placeholder {
    color: var(--text-muted);
  }
  .bp-fav {
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 14px;
    padding: 0 2px;
    line-height: 1;
  }
  .bp-fav:hover:not(:disabled) {
    color: var(--accent-gold);
  }
  .bp-fav-on {
    color: var(--accent-gold);
  }
  .bp-fav:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .bp-quick {
    width: 100%;
    text-align: left;
    justify-content: flex-start;
  }
  .bp-quick-list {
    margin: 0 14px 4px;
    padding: 0;
    list-style: none;
  }
  .bp-quick-list .bp-item {
    padding: 0;
  }
  .bp-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    font-size: 18px;
    cursor: pointer;
    padding: 0 4px;
    line-height: 1;
  }
  .bp-close:hover {
    color: var(--text-primary);
  }
  .bp-group-label {
    font-size: 11px;
    font-weight: 600;
    color: var(--text-muted);
    text-transform: uppercase;
    letter-spacing: 0.5px;
    margin: 8px 0 2px;
    padding: 0 18px;
  }
  .bp-checkout {
    font-size: 11px;
    color: var(--accent-cyan);
    flex-shrink: 0;
    margin-left: auto;
  }
  .bp-error {
    background: rgba(var(--error-rgb), 0.12);
    border-top: 1px solid rgba(var(--error-rgb), 0.25);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 8px 18px;
    color: var(--color-error);
    font-size: 12px;
    white-space: pre-wrap;
  }
  .bp-muted {
    color: var(--text-muted);
    font-size: 12px;
    text-align: center;
    padding: 24px 18px;
    margin: 0;
  }

  /* 新建分支 */
  .bp-create {
    display: flex;
    gap: 6px;
    padding: 8px 18px 2px;
  }
  .bp-input {
    flex: 1;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    font-family:
      ui-monospace, SFMono-Regular, "JetBrains Mono", Menlo, monospace;
    font-size: 12px;
    padding: 5px 8px;
    min-width: 0;
  }
  .bp-input:disabled {
    opacity: 0.4;
  }
  .bp-start {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    font-size: 11px;
    padding: 5px 4px;
    max-width: 130px;
    flex-shrink: 0;
  }
  .bp-start:disabled {
    opacity: 0.4;
  }
  .bp-create-btn {
    background: rgba(var(--neon-rgb), 0.12);
    border: 1px solid rgba(var(--neon-rgb), 0.25);
    border-radius: 4px;
    color: var(--text-primary);
    cursor: pointer;
    font-size: 11px;
    padding: 5px 10px;
    white-space: nowrap;
    flex-shrink: 0;
  }
  .bp-create-btn:hover:not(:disabled) {
    background: rgba(var(--neon-rgb), 0.18);
  }
  .bp-create-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }

  /* 分支列表 */
  .bp-list {
    list-style: none;
    margin: 0;
    padding: 6px 0 12px;
  }
  .bp-item {
    margin: 0;
  }
  .bp-row {
    display: flex;
    align-items: center;
  }
  .bp-more {
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 16px;
    line-height: 1;
    padding: 7px 14px;
    flex-shrink: 0;
  }
  .bp-more:hover:not(:disabled),
  .bp-more[aria-expanded="true"] {
    color: var(--text-primary);
    background: var(--bg-surface);
  }
  .bp-more:disabled {
    opacity: 0.3;
    cursor: default;
  }
  .bp-btn {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    background: transparent;
    border: none;
    border-radius: 0;
    color: var(--text-primary);
    cursor: pointer;
    font-size: 13px;
    padding: 7px 0 7px 18px;
    text-align: left;
    font-family:
      ui-monospace, SFMono-Regular, "JetBrains Mono", Menlo, monospace;
    min-width: 0;
  }
  .bp-btn:hover:not(:disabled) {
    background: var(--bg-surface);
  }
  .bp-btn:disabled {
    cursor: default;
    opacity: 0.5;
  }
  .bp-current .bp-btn {
    background: rgba(var(--cyan-rgb), 0.1);
  }
  .bp-name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bp-check {
    color: var(--accent-neon);
    font-weight: 700;
    flex-shrink: 0;
  }
  .bp-upstream {
    font-size: 11px;
    color: var(--text-muted);
    flex-shrink: 0;
    max-width: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bp-stats {
    display: flex;
    gap: 4px;
    flex-shrink: 0;
  }
  .badge {
    font-size: 10px;
    border-radius: 10px;
    padding: 1px 7px;
  }
  .ahead {
    background: rgba(var(--neon-rgb), 0.12);
    color: var(--accent-neon);
  }
  .behind {
    background: rgba(var(--cyan-rgb), 0.12);
    color: var(--accent-cyan);
  }

  /* 重命名输入 */
  .bp-rename-input {
    flex: 1;
    background: var(--bg-surface);
    border: 1px solid var(--accent-cyan);
    border-radius: 4px;
    color: var(--text-primary);
    font-family:
      ui-monospace, SFMono-Regular, "JetBrains Mono", Menlo, monospace;
    font-size: 13px;
    padding: 5px 8px;
    margin: 2px 0 2px 16px;
    min-width: 0;
  }
  .bp-rename-ok,
  .bp-rename-cancel {
    background: transparent;
    border: none;
    cursor: pointer;
    font-size: 15px;
    padding: 7px 8px;
    line-height: 1;
    flex-shrink: 0;
  }
  .bp-rename-ok {
    color: var(--accent-neon);
  }
  .bp-rename-cancel {
    color: var(--text-muted);
  }
  .bp-rename-ok:disabled {
    opacity: 0.3;
    cursor: default;
  }

  /* ⋯ 更多操作菜单 */
  .bp-menu {
    display: flex;
    flex-direction: column;
    background: var(--bg-elevated);
    border-top: 1px solid var(--border-default);
    border-bottom: 1px solid var(--border-default);
    padding: 4px 0;
  }
  .bp-menu-item {
    background: transparent;
    border: none;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 12px;
    text-align: left;
    padding: 7px 18px 7px 30px;
  }
  .bp-menu-item:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .bp-menu-danger:hover {
    background: rgba(var(--error-rgb), 0.15);
    color: var(--color-error);
  }
</style>

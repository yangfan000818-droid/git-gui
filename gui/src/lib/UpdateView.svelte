<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { onMount, onDestroy } from "svelte";
  import type { ConflictState } from "./gitTypes";
  import { hasPendingConflict } from "./conflictState";
  import {
    updateTarget,
    type BranchUpdate,
    type UpdateTarget,
  } from "./workspace";

  // ── 类型 ──
  interface UpdateOptions {
    strategy: "Merge" | "Rebase";
    ignore_whitespace: boolean;
    recurse_submodules: boolean;
  }
  interface AppSettings {
    update_strategy: "Merge" | "Rebase";
    ignore_whitespace: boolean;
  }
  interface Progress {
    opId: string;
    phase: string;
    percent: number | null;
    raw: string;
  }
  interface StashRef {
    label: string;
  }
  interface FastForwardedData {
    commits: number;
  }
  interface IntegratedData {
    commits: number;
    strategy: "Merge" | "Rebase";
  }
  interface ConflictedData {
    files: string[];
    autostash: StashRef | null;
  }
  interface StashRestoreConflictData {
    files: string[];
  }
  interface SubmoduleSyncFailedData {
    error: string;
  }
  // UpdateOutcome: externally tagged enum
  type OutcomeVariant =
    | "AlreadyUpToDate"
    | "FastForwarded"
    | "Integrated"
    | "Conflicted"
    | "StashRestoreConflict"
    | "Resolved"
    | "SubmoduleSyncFailed";
  type UpdateOutcome =
    | "AlreadyUpToDate"
    | "Resolved"
    | { FastForwarded: FastForwardedData }
    | { Integrated: IntegratedData }
    | { Conflicted: ConflictedData }
    | { StashRestoreConflict: StashRestoreConflictData }
    | { SubmoduleSyncFailed: SubmoduleSyncFailedData };

  function outcomeVariant(o: UpdateOutcome): OutcomeVariant {
    if (typeof o === "string") return o as OutcomeVariant;
    return Object.keys(o)[0] as OutcomeVariant;
  }
  function outcomeData<T>(o: UpdateOutcome): T | undefined {
    if (typeof o === "string") return undefined;
    return (o as unknown as Record<string, T>)[Object.keys(o)[0]];
  }

  let {
    path,
    submodules = [],
    title = "全部更新",
    subsOnly = false,
    pushAfterSuccess = false,
    onRefresh,
    onClose,
    onFinished,
  }: {
    path: string;
    submodules: UpdateTarget[];
    title?: string;
    // 仅子仓模式:跳过主仓库更新,直接逐个在各自当前分支更新子仓库。
    subsOnly?: boolean;
    // 「更新后推送」:整合成功后自动推送本仓(被拒于"远端领先"时由推送入口开启)。
    pushAfterSuccess?: boolean;
    onRefresh: () => Promise<void>;
    // 取消/放弃/手动关闭时调用(队列推送中用它停止整个队列)。
    onClose: () => void;
    // 成功完成(含更新后推送)时调用;提供则取代 onClose,供「全部推送」队列推进到下一个。
    onFinished?: () => void;
  } = $props();

  let targetLabel = $derived(
    submodules.some((repo) => !repo.parentPath) ? "仓库" : "子仓库",
  );
  // 仅子仓模式的范围提示:未初始化的将 init,其余 on-branch 更新。
  let subInitCount = $derived(
    submodules.filter((s) => s.subStatus === "Uninitialized").length,
  );
  let subUpdateCount = $derived(submodules.length - subInitCount);

  // ── 整合选项(onMount 从全局设置载入,不再每次弹选) ──
  let strategy = $state<"Merge" | "Rebase">("Merge");
  let ignoreWhitespace = $state(true);
  // 全部更新:主仓库整合时不自动递归子模块,子仓库改为在各自当前分支上 pull(留在原分支,不 detach)。
  let recurseSubmodules = $state(false);

  function buildOptions(): UpdateOptions {
    return {
      strategy,
      ignore_whitespace: ignoreWhitespace,
      recurse_submodules: recurseSubmodules,
    };
  }

  // ── 流程状态机(一键:打开即执行,无策略选择/计划预览) ──
  // idle 仅作出错重试态;首屏直接进 executing,onMount 自动开跑。
  type Phase =
    | "idle"
    | "executing"
    | "submodules_updating"
    | "outcome"
    | "conflict_waiting";
  let phase = $state<Phase>("executing");

  let error = $state("");
  let destroyed = false;
  let finishing = $state(false);
  let cancelled = $state(false);
  let outcome = $state<UpdateOutcome | null>(null);
  let opId = $state("");
  let progress = $state<Progress | null>(null);

  // ── 冲突解决状态(实际解决在独立窗口里;这里只记当前是哪个仓在解决) ──
  // conflictPath:主仓库 path 或子仓绝对路径;
  // resolvingSubIndex 非 null = 正在解决第 N 个子仓的冲突,解决/放弃后从 N+1 续跑。
  let conflictPath = $state("");
  let resolvingSubIndex = $state<number | null>(null);

  // ── 子仓库更新状态(主仓库整合成功后,逐个在各自当前分支 pull) ──
  interface SubResult {
    label: string;
    status: "ok" | "warn" | "fail";
    detail: string;
  }
  let subResults = $state<SubResult[]>([]);
  let subCurrent = $state(""); // 正在更新的子仓库路径

  // 把(非冲突的)SubmoduleUpdate 结果映射为展示(图标状态 + 文案)。
  function describeSub(r: BranchUpdate): {
    status: SubResult["status"];
    detail: string;
  } {
    if (typeof r === "object") {
      if ("Updated" in r) {
        return { status: "ok", detail: `已更新 ${r.Updated.commits} 个提交` };
      }
      return { status: "warn", detail: "冲突" }; // Conflicted/StashConflict 已在循环里拦截,兜底
    }
    switch (r) {
      case "Initialized":
        return { status: "ok", detail: "已初始化" };
      case "UpToDate":
        return { status: "ok", detail: "已是最新" };
      case "SyncedToRecorded":
        return { status: "ok", detail: "detached,已同步到记录提交" };
      case "SkippedDetached":
        return { status: "warn", detail: "跳过:游离 HEAD" };
      case "SkippedNoUpstream":
        return { status: "warn", detail: "跳过:无上游分支" };
    }
  }
  function subIcon(s: SubResult["status"]): string {
    return s === "ok" ? "✓" : s === "warn" ? "⚠" : "✕";
  }

  let unlisten: UnlistenFn | null = null;
  // 成功后延迟自动关闭的定时器(让 outcome 成功提示停留可见)。
  let autoCloseTimer: ReturnType<typeof setTimeout> | null = null;

  // 清理事件监听器。注意:不在此清 autoCloseTimer——doExecute 的 finally 会调
  // cleanup(),那发生在排程自动关闭之后,清掉会导致(全部更新/仅主仓)永不自动关。
  function cleanup() {
    if (unlisten) {
      unlisten();
      unlisten = null;
    }
  }

  // 中断待触发的自动关闭定时器(手动完成/放弃/卸载时调)。
  function clearAutoClose() {
    if (autoCloseTimer) {
      clearTimeout(autoCloseTimer);
      autoCloseTimer = null;
    }
  }

  // ── 一键入口:子仓模式逐个更新子仓,否则直接执行主仓更新(内部已含 fetch) ──
  async function startUpdate() {
    if (destroyed || cancelled) return;
    if (subsOnly) {
      await proceedToSubmodules();
    } else {
      await doExecute();
    }
  }

  // ── 执行 ──
  async function doExecute() {
    phase = "executing";
    error = "";
    outcome = null;
    progress = null;

    // 注册进度事件监听
    try {
      unlisten = await listen<Progress>("update-progress", (event) => {
        if (event.payload.opId === opId) progress = event.payload;
      });
    } catch {
      // 监听失败不阻塞(事件通道问题不应阻止更新)
    }

    try {
      if (destroyed || cancelled) return;
      opId = crypto.randomUUID();
      const result = await invoke<UpdateOutcome>("execute_update", {
        path,
        opId,
        options: buildOptions(),
      });
      if (destroyed) return;
      if (
        cancelled &&
        (typeof result === "string" ||
          "FastForwarded" in result ||
          "Integrated" in result)
      ) {
        // 整合已结束才收到取消时，停止后续子仓更新和推送。
        await onRefresh();
        onClose();
        return;
      }
      await handleMainOutcome(result);
    } catch (e) {
      if (cancelled && String(e) === "操作已取消") {
        // 取消是主动行为:直接关闭弹层,不停在 idle(避免"取消了还留个弹窗")。
        onClose();
        return;
      }
      cancelled = false;
      error = String(e);
      phase = "idle";
    } finally {
      opId = "";
      cleanup();
    }
  }

  // ── Step 3: 主仓库终态分流 ──
  // 冲突 → 进冲突解决(主仓库);其余终态 → 主仓库已完成,继续逐个更新子仓库。
  async function handleMainOutcome(o: UpdateOutcome) {
    outcome = o;
    const v = outcomeVariant(o);
    if (v === "SubmoduleSyncFailed") {
      phase = "outcome";
      return;
    }
    // 冲突 / stash 还原冲突:都交独立窗口解决(窗口按 conflict_state 自行决定走法)。
    if (v === "Conflicted" || v === "StashRestoreConflict") {
      conflictPath = path; // 主仓库
      resolvingSubIndex = null;
      await enterConflict();
      return;
    }
    // AlreadyUpToDate / FastForwarded / Integrated / Resolved
    await proceedToSubmodules();
  }

  // 进入冲突解决:打开独立窗口,本视图进入等待态,待 conflict-done 事件续跑。
  async function enterConflict() {
    phase = "conflict_waiting";
    try {
      await invoke("open_conflict_window", { path: conflictPath });
    } catch (e) {
      error = String(e);
    }
  }

  // 主仓库整合完成后,把每个子仓库在**各自当前分支**上更新(pull,留在原分支,不 detach)。
  async function proceedToSubmodules() {
    if (submodules.length === 0) {
      phase = "outcome";
      if (canAutoClose()) scheduleAutoClose();
      return;
    }
    subResults = [];
    await processSubmodulesFrom(0);
  }

  // 从第 start 个子仓起逐个更新;遇冲突则暂停进 ConflictView,解决/放弃后从下一个续跑。
  // 单个失败不阻断,逐个记录结果,全部处理完进 outcome 汇总。
  async function processSubmodulesFrom(start: number) {
    phase = "submodules_updating";
    for (let i = start; i < submodules.length; i++) {
      if (destroyed || cancelled) break;
      const sub = submodules[i];
      subCurrent = sub.label;
      opId = crypto.randomUUID();
      try {
        const r = await updateTarget(sub, buildOptions(), opId);
        if (destroyed) return;
        if (cancelled) break;
        if (typeof r === "object" && !("Updated" in r)) {
          subCurrent = "";
          resolvingSubIndex = i;
          conflictPath =
            "Conflicted" in r
              ? r.Conflicted.repo_path
              : r.StashConflict.repo_path;
          await enterConflict();
          return;
        }
        const { status, detail } = describeSub(r);
        subResults = [...subResults, { label: sub.label, status, detail }];
      } catch (e) {
        if (cancelled && String(e) === "操作已取消") break;
        subResults = [
          ...subResults,
          { label: sub.label, status: "fail", detail: String(e) },
        ];
      } finally {
        opId = "";
      }
    }
    if (destroyed) return;
    subCurrent = "";
    if (cancelled) {
      if (subResults.length > 0 || outcome !== null) await onRefresh();
      onClose();
      return;
    }
    phase = "outcome";
    if (canAutoClose()) scheduleAutoClose();
  }

  // 子仓冲突解决/放弃后:记录该子仓结果,从下一个子仓继续。
  // idxOverride 用于「跳过此仓」:调用前已清空 conflictPath 并显式传入已记录的索引。
  async function resumeAfterSub(
    status: SubResult["status"],
    detail: string,
    idxOverride?: number,
  ) {
    const idx = idxOverride ?? resolvingSubIndex!;
    subResults = [
      ...subResults,
      { label: submodules[idx].label, status, detail },
    ];
    resolvingSubIndex = null;
    conflictPath = "";
    await processSubmodulesFrom(idx + 1);
  }

  // 跳过当前冲突的子仓,继续更新其余子仓。
  // 先记录 idx 并清空 conflictPath,防止旧冲突窗口的 conflict-done 事件误推进。
  function skipCurrentSub() {
    if (resolvingSubIndex === null) return;
    const idx = resolvingSubIndex;
    conflictPath = "";
    void resumeAfterSub("warn", "已跳过（存在冲突，可稍后在主界面解决）", idx);
  }

  // 独立冲突窗口解决/放弃后续跑:主仓 → 继续更新子仓;子仓 → 下一个子仓。
  // 窗口侧已完成 continue/finish/abort,这里只推进本视图的状态机。
  async function onConflictDone(action: "resolved" | "aborted") {
    if (phase !== "conflict_waiting") return;
    error = "";
    if (action === "aborted" || cancelled) {
      if (resolvingSubIndex === null) {
        await onRefresh();
        reset();
        onClose();
      } else {
        await resumeAfterSub("warn", "已放弃");
      }
      return;
    }
    if (resolvingSubIndex === null) {
      outcome = "Resolved";
      await proceedToSubmodules();
    } else {
      await resumeAfterSub("ok", "冲突已解决");
    }
  }

  // 成功类终态(可自动关闭 / 可在其后推送)。
  function isSuccessOutcome(): boolean {
    if (!outcome) return false;
    const v = outcomeVariant(outcome);
    return (
      v === "AlreadyUpToDate" ||
      v === "FastForwarded" ||
      v === "Integrated" ||
      v === "Resolved"
    );
  }

  // 「更新后推送」:整合成功后自动推送本仓。成功返回 true;失败停在 idle 显示错误(不关闭),返回 false。
  async function doPushAfter(): Promise<boolean> {
    try {
      const r = await invoke<"Success" | "NoUpstream" | "NonFastForward">(
        "repo_push",
        { path },
      );
      if (r === "Success") return true;
      error =
        r === "NonFastForward"
          ? "已更新,但远端又有新提交,推送再次被拒绝,请重试。"
          : "已更新,但当前分支没有 upstream,未能推送。";
    } catch (e) {
      error = String(e);
    }
    phase = "idle";
    return false;
  }

  // ── 成功后刷新并关闭弹层 ──
  async function finishAndRefresh() {
    if (phase !== "outcome" || finishing || destroyed) return;
    finishing = true;
    clearAutoClose();
    try {
      if (pushAfterSuccess && isSuccessOutcome() && !(await doPushAfter()))
        return;
      await onRefresh();
      if (destroyed) return;
      const advance = !cancelled && isSuccessOutcome();
      reset();
      if (advance && onFinished) onFinished();
      else onClose();
    } finally {
      finishing = false;
    }
  }

  // 是否可以自动关闭：子仓无失败/警告,且(仅子仓模式)或(主仓成功类 outcome)。
  function canAutoClose(): boolean {
    // 子仓有失败/警告 → 保留弹窗展示结果,不自动关。
    if (subResults.some((r) => r.status === "fail" || r.status === "warn"))
      return false;
    // 仅子仓模式无主仓 outcome,子仓全部成功即可自动关。
    if (subsOnly) return true;
    // 主仓模式:需成功类 outcome。
    if (!outcome) return false;
    const v = outcomeVariant(outcome);
    return (
      v === "AlreadyUpToDate" ||
      v === "FastForwarded" ||
      v === "Integrated" ||
      v === "Resolved"
    );
  }

  // 成功且可自动关闭:让 outcome 成功提示停留 3s 再刷新关闭(否则一闪而过)。
  function scheduleAutoClose() {
    if (autoCloseTimer) clearTimeout(autoCloseTimer);
    autoCloseTimer = setTimeout(() => {
      autoCloseTimer = null;
      // 期间用户可能已手动完成/进入冲突,再确认仍是可自动关的 outcome 态。
      if (phase === "outcome" && canAutoClose()) void finishAndRefresh();
    }, 3000);
  }

  function reset() {
    cleanup();
    clearAutoClose();
    phase = "idle";
    error = "";
    outcome = null;
    progress = null;
    conflictPath = "";
    resolvingSubIndex = null;
    subResults = [];
    subCurrent = "";
    cancelled = false;
  }

  // 打开即:载入全局设置 → 检测中断的整合(有则进冲突解决) → 否则一键开跑。
  onMount(async () => {
    try {
      const s = await invoke<AppSettings>("get_settings");
      strategy = s.update_strategy;
      ignoreWhitespace = s.ignore_whitespace;
    } catch {
      // 读设置失败用默认值(Merge / 忽略空白)
    }
    if (destroyed || cancelled) return;
    // 冲突窗口解决/放弃后回传,续跑本视图的状态机。
    conflictDoneUnlisten = await listen<{
      path: string;
      action: "resolved" | "aborted";
    }>("conflict-done", (e) => {
      if (e.payload.path !== conflictPath) return;
      void onConflictDone(e.payload.action);
    });
    if (destroyed || cancelled) {
      conflictDoneUnlisten();
      return;
    }
    // 仅子仓模式不动主仓库,跳过主仓库未完成整合的检测。
    if (!subsOnly) {
      try {
        // stash 还原冲突没有 MERGE_HEAD,也需要先处理再推送。
        const pending = await invoke<ConflictState>("repo_conflict_state", {
          path,
        });
        if (destroyed || cancelled) return;
        if (hasPendingConflict(pending)) {
          conflictPath = path;
          resolvingSubIndex = null;
          await enterConflict(); // 交独立窗口解决
          return;
        }
      } catch {
        // 仓库无未完成整合，正常忽略
      }
    }
    await startUpdate();
  });

  let conflictDoneUnlisten: UnlistenFn | null = null;
  onDestroy(() => {
    destroyed = true;
    cleanup();
    clearAutoClose();
    conflictDoneUnlisten?.();
  });

  function cancelOp() {
    // executing / submodules_updating 阶段:设标志并通知后端中止当前 git 子进程
    if (
      (phase === "executing" || phase === "submodules_updating") &&
      !cancelled
    ) {
      cancelled = true;
      if (opId) void invoke("cancel_op", { opId });
      else onClose();
      return;
    }
  }

  // 若冲突窗口被外部放弃/已解决而未回传事件,主动检查仓库状态解除等待。
  async function checkConflictWaitingStatus() {
    if (phase !== "conflict_waiting" || !conflictPath) return;
    try {
      const cs = await invoke<ConflictState>("repo_conflict_state", {
        path: conflictPath,
      });
      if (!hasPendingConflict(cs)) {
        await onRefresh();
        reset();
        onClose();
        return;
      }
      error = `仍有未完成冲突或整合（${cs.files.length} 个文件），请继续在冲突窗口处理。`;
    } catch (e) {
      error = String(e);
    }
  }

  // ── 辅助 ──
  function onActivate(e: KeyboardEvent, fn: () => void) {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      fn();
    }
  }

  function variantLabel(v: OutcomeVariant | string): string {
    switch (v) {
      case "AlreadyUpToDate":
        return "已是最新";
      case "FastForwarded":
        return "快进完成";
      case "Integrated":
        return "整合完成";
      case "Conflicted":
        return "发现冲突";
      case "StashRestoreConflict":
        return "Stash 还原冲突";
      case "Resolved":
        return "冲突已解决";
      case "SubmoduleSyncFailed":
        return "子仓库同步失败";
      default:
        return v;
    }
  }
</script>

<div class="update-view">
  <div class="update-header">
    <h2 class="update-title">{title}</h2>
    <button
      class="btn-close"
      onclick={onClose}
      disabled={phase === "executing" ||
        phase === "submodules_updating" ||
        finishing}
      title="关闭"
    >
      ✕
    </button>
  </div>

  {#if error}
    <pre class="update-error">{error}</pre>
  {/if}

  <!-- ── idle: 出错/重试态(首屏由 onMount 自动进入执行,无需手动点) ── -->
  {#if phase === "idle"}
    <div class="update-idle">
      {#if subsOnly}
        <p class="update-scope">
          {#if subInitCount > 0 && subUpdateCount > 0}
            将初始化 {subInitCount} 个、并把 {subUpdateCount}
            个{targetLabel}在各自当前分支上更新（留在原分支）。
          {:else if subInitCount > 0}
            将初始化 {subInitCount} 个子仓库（拉到父仓库记录的提交）。
          {:else}
            将把 {subUpdateCount} 个{targetLabel}在各自当前分支上更新（留在原分支）。
          {/if}
        </p>
      {:else}
        <p class="update-scope">
          将更新主仓库{#if submodules.length > 0}，并把 {submodules.length}
            个子仓库在各自当前分支上更新（留在原分支）{/if}。
        </p>
      {/if}
      <button
        class="btn-primary"
        onclick={() => phase === "idle" && startUpdate()}
        title="按全局策略更新:fetch → 整合（autostash 兜底）;有冲突会停下逐个解决"
      >
        {error ? "重试" : "更新"}
      </button>
    </div>
  {/if}

  <!-- ── executing: 进度条 + 取消 ── -->
  {#if phase === "executing"}
    <div class="executing">
      <div class="progress-bar-wrap">
        <div
          class="progress-bar-fill"
          class:indeterminate={progress?.percent == null}
          style="width: {progress?.percent ?? 0}%"
          role="progressbar"
          aria-valuenow={progress?.percent ?? 0}
          aria-valuemin="0"
          aria-valuemax="100"
        ></div>
        <span class="progress-text">
          {progress?.phase ?? "准备中…"}
          {#if progress?.percent != null}
            ({progress?.percent}%){/if}
        </span>
      </div>
      {#if progress?.raw}
        <pre class="progress-raw">{progress.raw}</pre>
      {/if}
      <button
        class="btn-danger"
        onclick={cancelOp}
        disabled={cancelled}
        title="整合前可取消更新，整合开始后将停止后续操作"
      >
        {cancelled ? "正在取消…" : "取消"}
      </button>
    </div>
  {/if}

  <!-- ── submodules_updating: 逐个更新子仓库 ── -->
  {#if phase === "submodules_updating"}
    <div class="sub-updating">
      <p class="sub-updating-title">
        正在更新{targetLabel}（各自当前分支 pull）…
      </p>
      <ul class="sub-progress-list">
        {#each subResults as r (r.label)}
          <li
            class:sub-fail={r.status === "fail"}
            class:sub-warn={r.status === "warn"}
          >
            <span class="sub-icon">{subIcon(r.status)}</span>
            {r.label}
          </li>
        {/each}
        {#if subCurrent}
          <li class="sub-current">
            <span class="sub-icon">⋯</span>
            {subCurrent}
          </li>
        {/if}
      </ul>
      <button
        class="btn-danger"
        onclick={cancelOp}
        disabled={cancelled}
        title="整合前可取消当前仓库更新，并停止后续仓库"
      >
        {cancelled ? "正在取消…" : "取消"}
      </button>
    </div>
  {/if}

  <!-- ── outcome: 终态展示 ── -->
  {#if phase === "outcome" && (outcome || subsOnly)}
    {@const subProblem = subResults.some(
      (r) => r.status === "fail" || r.status === "warn",
    )}
    <div
      class="outcome-card"
      class:outcome-success={outcome ? isSuccessOutcome() : !subProblem}
      class:outcome-warn={outcome ? !isSuccessOutcome() : subProblem}
    >
      {#if outcome}
        {@const v = outcomeVariant(outcome)}
        <h3>{variantLabel(v)}</h3>
        {#if v === "AlreadyUpToDate"}
          <p>仓库已是最新，无需更新。</p>
        {:else if v === "FastForwarded"}
          {@const d = outcomeData<FastForwardedData>(outcome)!}
          <p>已快进 {d.commits} 个提交。</p>
        {:else if v === "Integrated"}
          {@const d = outcomeData<IntegratedData>(outcome)!}
          <p>
            已通过 {d.strategy === "Merge" ? "合并" : "变基"} 整合 {d.commits} 个提交。
          </p>
        {:else if v === "Resolved"}
          <p>冲突已解决，整合完成。</p>
        {:else if v === "StashRestoreConflict"}
          {@const d = outcomeData<StashRestoreConflictData>(outcome)!}
          <p>
            整合已成功，但还原之前的工作区改动时发生冲突。以下文件需要手动处理：
          </p>
          <ul class="file-list">
            {#each d.files as f}
              <li>{f}</li>
            {/each}
          </ul>
          <p class="hint">
            用 git stash pop 取出 stash 中的改动，手动合并后提交。
          </p>
        {:else if v === "SubmoduleSyncFailed"}
          {@const d = outcomeData<SubmoduleSyncFailedData>(outcome)!}
          <p>主仓库已更新，但子仓库同步失败：</p>
          <pre class="update-error">{d.error}</pre>
        {/if}
      {:else}
        <h3>{targetLabel}更新完成</h3>
      {/if}

      {#if subResults.length > 0}
        <div class="sub-results">
          <h4>{targetLabel}更新</h4>
          <ul class="sub-result-list">
            {#each subResults as r (r.label)}
              <li
                class:sub-fail={r.status === "fail"}
                class:sub-warn={r.status === "warn"}
              >
                <span class="sub-icon">{subIcon(r.status)}</span>
                <span class="sub-label">{r.label}</span>
                <span class="sub-detail" title={r.detail}>{r.detail}</span>
              </li>
            {/each}
          </ul>
        </div>
      {/if}

      <button
        class="btn-primary"
        onclick={finishAndRefresh}
        disabled={finishing}
        title="完成,刷新仓库状态"
      >
        完成
      </button>
    </div>
  {/if}

  <!-- ── conflict_waiting: 在独立窗口中解决冲突 ── -->
  {#if phase === "conflict_waiting"}
    <div class="conflict-waiting">
      <p class="cw-title">正在独立窗口中解决冲突…</p>
      {#if resolvingSubIndex !== null}
        <p class="cw-progress">
          第 {resolvingSubIndex + 1} / {submodules.length} 个{targetLabel}「{submodules[
            resolvingSubIndex
          ].label}」
        </p>
        <p class="cw-remaining">
          剩余 {submodules.length - resolvingSubIndex - 1} 个{targetLabel}待更新
        </p>
      {/if}
      <p class="cw-sub">
        {#if resolvingSubIndex !== null}
          解决后将继续更新剩余{targetLabel}
        {:else}
          解决或放弃后,本次更新会自动继续
        {/if}
      </p>
      <div class="cw-actions">
        <button
          class="btn-primary"
          onclick={() => invoke("open_conflict_window", { path: conflictPath })}
          title="若误关了冲突窗口,点此重新打开"
        >
          重新打开冲突窗口
        </button>
        <button
          class="btn-secondary"
          onclick={() => void checkConflictWaitingStatus()}
          title="若已在终端或别处处理完,探测状态并退出等待"
        >
          检查状态
        </button>
        {#if resolvingSubIndex !== null}
          <button
            class="btn-secondary"
            onclick={skipCurrentSub}
            title="跳过当前有冲突的{targetLabel},继续更新其余{targetLabel}(当前仓保持冲突状态,可稍后在主界面解决)"
          >
            跳过此仓，继续更新其余
          </button>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  .update-view {
    padding: 16px;
    font-size: 13px;
  }

  /* ── 弹层头部 ── */
  .update-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 14px;
  }
  .update-title {
    margin: 0;
    font-size: 15px;
    color: var(--text-primary);
  }
  .btn-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 16px;
    line-height: 1;
    padding: 4px 8px;
    border-radius: 4px;
  }
  .btn-close:hover {
    background: var(--border-default);
    color: var(--text-primary);
  }
  .btn-close:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .update-scope {
    color: var(--text-secondary);
    font-size: 12px;
    margin: 0 0 10px;
  }

  /* ── 子仓库更新进度 / 结果 ── */
  .sub-updating {
    max-width: 480px;
  }
  .sub-updating-title {
    color: var(--text-secondary);
    margin: 0 0 8px;
  }
  .sub-progress-list,
  .sub-result-list {
    list-style: none;
    margin: 0;
    padding: 0;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .sub-progress-list li,
  .sub-result-list li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 3px 0;
    color: var(--accent-neon);
  }
  .sub-progress-list li.sub-fail,
  .sub-result-list li.sub-fail {
    color: var(--color-error);
  }
  .sub-progress-list li.sub-warn,
  .sub-result-list li.sub-warn {
    color: var(--accent-gold);
  }
  .sub-current {
    color: var(--text-muted) !important;
  }
  .conflict-waiting {
    max-width: 480px;
    background: rgba(var(--warn-rgb), 0.12);
    border: 1px solid rgba(var(--warn-rgb), 0.35);
    border-radius: 6px;
    padding: 16px;
  }
  .cw-title {
    margin: 0 0 6px;
    color: var(--accent-gold);
    font-weight: 600;
  }
  .cw-progress {
    margin: 0 0 4px;
    color: var(--text-primary);
    font-size: 13px;
    font-weight: 600;
  }
  .cw-remaining {
    margin: 0 0 6px;
    color: var(--accent-gold);
    font-size: 12px;
  }
  .cw-sub {
    margin: 0 0 12px;
    color: var(--text-secondary);
    font-size: 12px;
  }
  .sub-icon {
    flex-shrink: 0;
    width: 12px;
    text-align: center;
  }
  .sub-results {
    margin: 14px 0 4px;
  }
  .sub-results h4 {
    margin: 0 0 6px;
    font-size: 12px;
    color: var(--text-secondary);
    font-weight: 600;
  }
  .sub-label {
    flex-shrink: 0;
  }
  .sub-detail {
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .update-error {
    background: var(--danger-bg);
    border: 1px solid rgba(var(--error-rgb), 0.25);
    border-radius: 6px;
    padding: 8px 12px;
    color: var(--color-error);
    white-space: pre-wrap;
    font-size: 12px;
    margin: 0 0 12px;
  }
  .hint {
    color: var(--text-muted);
    font-size: 12px;
  }

  /* ── 按钮 ── */
  .btn-primary {
    background: var(--accent-cyan);
    border: none;
    border-radius: 6px;
    color: #fff;
    padding: 6px 16px;
    font-size: 13px;
    cursor: pointer;
  }
  .btn-primary:hover {
    background: var(--cyan-strong);
  }
  .btn-primary:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .btn-danger {
    background: rgba(var(--error-rgb), 0.2);
    border: none;
    border-radius: 6px;
    color: #fff;
    padding: 6px 16px;
    font-size: 13px;
    cursor: pointer;
  }
  .btn-danger:hover {
    background: rgba(var(--error-rgb), 0.25);
  }
  /* ── 进度条(executing) ── */
  .executing {
    max-width: 480px;
  }
  .progress-bar-wrap {
    position: relative;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    height: 28px;
    overflow: hidden;
    margin-bottom: 8px;
  }
  .progress-bar-fill {
    background: var(--accent-cyan);
    height: 100%;
    transition: width 0.3s ease;
    border-radius: 5px 0 0 5px;
    min-width: 0;
  }
  /* indeterminate 模式:无百分比阶段(fetch 后的整合/stash/同步等),
     用条纹滚动动画表明仍在工作,不再卡在 100%。 */
  .progress-bar-fill.indeterminate {
    width: 100% !important;
    background-image: linear-gradient(
      -45deg,
      var(--accent-cyan) 0%,
      var(--accent-cyan) 40%,
      rgba(255, 255, 255, 0.25) 50%,
      var(--accent-cyan) 60%,
      var(--accent-cyan) 100%
    );
    background-size: 40px 40px;
    animation: progress-stripes 0.9s linear infinite;
    border-radius: 5px;
  }
  @keyframes progress-stripes {
    from {
      background-position: 0 0;
    }
    to {
      background-position: 40px 0;
    }
  }
  .progress-text {
    position: absolute;
    top: 50%;
    left: 12px;
    transform: translateY(-50%);
    color: var(--text-primary);
    font-size: 12px;
  }
  .progress-raw {
    color: var(--text-muted);
    font-size: 11px;
    margin: 4px 0 8px;
    white-space: pre-wrap;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  }

  /* ── 终态卡片 ── */
  .outcome-card {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    padding: 14px 18px;
    max-width: 480px;
  }
  .outcome-success {
    border-color: rgba(var(--neon-rgb), 0.2);
  }
  .outcome-warn {
    border-color: #5a4a2d;
  }
  .outcome-card h3 {
    margin: 0 0 8px;
    font-size: 14px;
  }
  .outcome-card p {
    margin: 4px 0;
  }
  .outcome-card .file-list {
    color: var(--color-error);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    padding-left: 20px;
  }

  /* ── 冲突等待操作 ── */
  .cw-actions {
    display: flex;
    justify-content: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .btn-secondary {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    color: var(--text-primary);
    padding: 6px 14px;
    font-size: 13px;
    cursor: pointer;
  }
  .btn-secondary:hover:not(:disabled) {
    border-color: var(--accent-cyan);
  }

  /* ── 冲突解决（由 ConflictView 组件自行管理样式） ── */
</style>

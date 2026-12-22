<script lang="ts">
  // 独立冲突解决窗口:取上下文(仓库路径)→ 渲染 ConflictView;解决/放弃后
  // emit conflict-done 通知主窗刷新并自关。可自由调整大小 / 全屏。
  import { invoke } from "@tauri-apps/api/core";
  import { emit, listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { applyAppearance } from "$lib/appearance";
  import { watchGlassRegions } from "$lib/glass";
  import { installCyberEffects } from "$lib/cyberEffects";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { ask } from "@tauri-apps/plugin-dialog";
  import { onMount, onDestroy, untrack } from "svelte";
  import ConflictView from "$lib/ConflictView.svelte";
  import {
    classifyContinueOutcome,
    detectStaleReason,
  } from "$lib/conflictState";
  import type {
    AppearanceSettings,
    ConflictFile,
    ConflictState,
    IntegrationKind,
    StashRef,
  } from "$lib/gitTypes";
  import "../../lib/themes.css";

  interface ConflictContext {
    path: string;
    initial_file: string | null;
  }

  let path = $state("");
  let initialFile = $state<string | undefined>(undefined);
  let files = $state<ConflictFile[]>([]);
  let autostash = $state<StashRef | null>(null);
  let restoreWarning = $state<string | null>(null);
  let kind = $state<IntegrationKind>("None");
  let stashRestore = $derived(kind === "None");
  // 记录本窗口自身已解决的文件路径,供 probeStale 区分"自己刚解的"与"外部变动"。
  let resolvedPaths = $state<Set<string>>(new Set());
  let ready = $state(false);
  let error = $state("");
  let notice = $state(""); // 非错误提示(如多提交变基推进到下一个冲突)
  // 窗口内容已过期(整合在别处结束 / 外部改动了冲突文件);提示用户刷新,不自动重挂打断操作。
  let stale = $state("");
  let dirty = $state(false); // ConflictView 上报:编辑页有未写入的取舍
  let busy = $state(false); // 继续 / 放弃进行中
  let opBusy = $state(false); // 编辑、选边、撤销或确认中
  let pendingContext = $state<ConflictContext | null>(null);
  let retryContext: ConflictContext | undefined;
  let completed = $state<"resolved" | "aborted" | null>(null);
  let notified = false;
  let reloadKey = $state(0); // 上下文变化 / 多提交再冲突时强制 ConflictView 重挂
  let contextSeq = 0; // 请求序号:防止连发 conflict-context-changed 乱序响应覆盖新上下文

  async function loadAppearance() {
    try {
      const s = await invoke<AppearanceSettings>("get_settings");
      applyAppearance(s);
    } catch {
      applyAppearance({ theme: "neon-dark" });
    }
  }

  // 重获焦点时静默探测:窗口只在 onMount / 上下文切换时取过状态,期间用户可能在终端
  // 解决了冲突,或在主窗 banner 放弃了整合。只提示,不自动重挂——重挂会丢正在做的取舍。
  async function probeStale(): Promise<boolean> {
    if (!ready || !path || busy || opBusy || completed) return false;
    const seq = contextSeq;
    const resolved = resolvedPaths;
    try {
      const cs = await invoke<ConflictState>("repo_conflict_state", {
        path,
      });
      if (
        seq !== contextSeq ||
        resolved !== resolvedPaths ||
        busy ||
        opBusy ||
        completed
      )
        return false;
      stale = detectStaleReason(
        {
          kind,
          files,
          autostashLabel: autostash?.label ?? null,
          resolvedPaths,
        },
        cs,
      );
      return stale !== "";
    } catch {
      // 探测失败不打扰用户,保持现状。
      return false;
    }
  }

  // 重载会重建 ConflictView,正在进行的取舍会丢 → 先确认。
  async function reloadContext(overrideCtx?: ConflictContext) {
    if (completed) return;
    if (busy || opBusy) {
      if (overrideCtx) pendingContext = overrideCtx;
      return;
    }
    const sameTarget =
      ready &&
      overrideCtx &&
      overrideCtx.path === path &&
      (overrideCtx.initial_file ?? undefined) === initialFile;
    if (sameTarget) {
      const isStale = await probeStale();
      if (!dirty && isStale) {
        await loadContext(overrideCtx);
      }
      return;
    }
    if (dirty) {
      opBusy = true;
      try {
        const ok = await ask(
          "当前文件有未写入的取舍,载入新的冲突上下文会丢弃它们。确定继续?",
          { title: "未保存", kind: "warning" },
        );
        if (!ok) return;
        dirty = false;
      } finally {
        opBusy = false;
      }
    }
    if (overrideCtx) {
      void invoke("sync_conflict_context", {
        path: overrideCtx.path,
        initialFile: overrideCtx.initial_file,
      }).catch(() => {});
    }
    await loadContext(overrideCtx);
  }

  // 处理操作期间主窗最后一次打开请求,避免卸载正在写入的编辑器。
  $effect(() => {
    if (!pendingContext || busy || opBusy || completed) return;
    const next = pendingContext;
    pendingContext = null;
    untrack(() => void reloadContext(next));
  });

  async function loadContext(overrideCtx?: ConflictContext) {
    const seq = ++contextSeq;
    retryContext = overrideCtx;
    ready = false;
    error = "";
    notice = "";
    stale = "";
    try {
      const ctx =
        overrideCtx ??
        (await invoke<ConflictContext | null>("get_conflict_context"));
      if (seq !== contextSeq) return;
      if (!ctx) {
        error = "无冲突上下文";
        return;
      }
      const cs = await invoke<ConflictState>("repo_conflict_state", {
        path: ctx.path,
      });
      if (seq !== contextSeq) return;
      path = ctx.path;
      initialFile = ctx.initial_file ?? undefined;
      kind = cs.kind;
      files = cs.files;
      autostash = cs.autostash;
      restoreWarning = cs.restore_warning ?? null;
      resolvedPaths = new Set();
      reloadKey++;
      ready = true;
    } catch (e) {
      if (seq !== contextSeq) return;
      error = String(e);
    }
  }

  let unlisten: UnlistenFn | null = null;
  let unlistenClose: UnlistenFn | null = null;
  let unlistenFocus: UnlistenFn | null = null;
  let unlistenAppearance: UnlistenFn | null = null;
  let cleanupGlass: (() => void) | undefined;
  let cleanupCyberEffects: (() => void) | undefined;
  onMount(async () => {
    cleanupGlass = watchGlassRegions();
    cleanupCyberEffects = installCyberEffects();
    await loadAppearance();
    unlistenAppearance = await listen<AppearanceSettings>(
      "appearance-changed",
      (e) => {
        if (e.payload) applyAppearance(e.payload);
      },
    );
    unlisten = await listen<ConflictContext | null>(
      "conflict-context-changed",
      (e) => {
        void reloadContext(e.payload ?? undefined);
      },
    );
    // 切出去(终端解冲突 / 主窗放弃整合)再切回来 → 探测一次,对标主窗的 focus 刷新。
    unlistenFocus = await getCurrentWindow().onFocusChanged(
      ({ payload: focused }) => {
        if (focused) void probeStale();
      },
    );
    // 关窗前确认:未写入的取舍不能被一个红叉静默吞掉。
    unlistenClose = await getCurrentWindow().onCloseRequested(async (e) => {
      if (opBusy || (busy && !notified)) {
        e.preventDefault();
        return;
      }
      if (!dirty) return;
      e.preventDefault(); // 必须在 await 之前调用才生效
      opBusy = true;
      try {
        const ok = await ask("有未写入的取舍,关闭窗口会丢弃。确定关闭?", {
          title: "未保存",
          kind: "warning",
        });
        if (ok) await getCurrentWindow().destroy();
      } finally {
        opBusy = false;
      }
    });
    await loadContext();
  });
  onDestroy(() => {
    unlisten?.();
    unlistenClose?.();
    unlistenFocus?.();
    unlistenAppearance?.();
    cleanupGlass?.();
    cleanupCyberEffects?.();
  });

  // Git 命令已成功。通知或关窗失败时,重试只补上尚未执行成功的步骤。
  async function finishAndClose(action: "resolved" | "aborted") {
    completed = action;
    stale = "";
    dirty = false; // 已落盘,别再拦关窗
    error = "";
    try {
      if (!notified) {
        await emit("conflict-done", { path, action });
        notified = true;
      }
      await getCurrentWindow().close();
    } catch (e) {
      error = (notified ? "关闭窗口失败" : "通知主窗口失败") + "：" + String(e);
    }
  }

  async function doContinue() {
    if (busy || opBusy || completed) return;
    busy = true;
    error = "";
    notice = "";
    try {
      if (stashRestore) {
        await invoke("finish_stash_restore_cmd", { path, autostash });
      } else {
        const r = await invoke<unknown>("continue_update_cmd", {
          path,
          autostash,
          recurseSubmodules: false,
        });
        const outcome = classifyContinueOutcome(r);
        // 仍冲突 → 重载续解,不关窗。清空 initialFile,避免下一轮变基含同名文件时再次强跳编辑器。
        if (outcome.kind === "conflicted") {
          await loadContext({ path, initial_file: null });
          if (!ready) return;
          notice =
            kind === "Rebase"
              ? `当前变基步骤有 ${files.length} 个冲突文件。不同提交可能修改同一文件，请按当前版本处理。`
              : `已重新载入当前的 ${files.length} 个冲突文件，请解决后继续。`;
          return;
        }
        if (outcome.kind === "stash_restore_conflict") {
          await loadContext({ path, initial_file: null });
          if (!ready) return;
          notice = `整合已完成，但还原暂存改动时产生了 ${files.length} 个冲突文件，请继续解决后点「完成还原」。`;
          return;
        }
        if (outcome.kind === "submodule_sync_failed") {
          error = `主仓库整合已完成，但子仓库同步失败：\n${outcome.error}`;
          return;
        }
      }
      await finishAndClose("resolved");
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function doAbort() {
    if (busy || opBusy || completed) return;
    const msg = stashRestore
      ? "确定放弃还原？工作区回到整合后状态,你的改动仍保留在 stash 里可重试。"
      : "确定放弃本次整合？工作区将回到整合前的状态。";
    busy = true;
    error = "";
    notice = "";
    try {
      if (!(await ask(msg, { title: "放弃", kind: "warning" }))) return;
      if (stashRestore) {
        await invoke("abort_stash_restore_cmd", { path });
      } else {
        await invoke("abort_update_cmd", { path, autostash });
      }
      await finishAndClose("aborted");
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="conflict-window">
  <div class="titlebar-drag-region" data-tauri-drag-region></div>
  {#if error}
    <pre class="cw-error">{error}</pre>
  {/if}
  {#if notice}
    <p class="cw-notice" role="status">{notice}</p>
  {/if}
  {#if ready && !completed && restoreWarning}
    <pre
      class="cw-error"
      role="alert">部分改动还原失败，解决冲突后将保留 stash。{"\n"}{restoreWarning}</pre>
  {/if}
  {#if stale}
    <div class="cw-stale" role="status">
      <span>{stale}</span>
      <button
        class="cw-stale-btn"
        disabled={busy || opBusy}
        onclick={() => void reloadContext()}>刷新</button
      >
    </div>
  {/if}
  {#if completed}
    {#if error}
      {@const action = completed}
      <div class="cw-loading">
        <button class="cw-stale-btn" onclick={() => finishAndClose(action)}
          >重试</button
        >
      </div>
    {/if}
  {:else if ready}
    {#key reloadKey}
      <ConflictView
        {path}
        conflictFiles={files}
        {autostash}
        {initialFile}
        {restoreWarning}
        integrationKind={kind}
        bind:opBusy
        onContinue={doContinue}
        onAbort={doAbort}
        onReload={() => reloadContext()}
        onDirtyChange={(d) => (dirty = d)}
        onResolvedPathsChange={(s) => (resolvedPaths = s)}
      />
    {/key}
  {:else if error}
    <div class="cw-loading">
      <button class="cw-stale-btn" onclick={() => loadContext(retryContext)}
        >重试</button
      >
    </div>
  {:else}
    <p class="cw-loading">加载冲突…</p>
  {/if}
</div>

<style>
  :global(html),
  :global(body) {
    height: 100%;
    margin: 0;
    overflow: hidden;
    overscroll-behavior: none;
  }
  .conflict-window {
    height: 100%;
    overflow: hidden;
    overscroll-behavior: none;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    background: var(--bg-base, #0d1117);
    color: var(--text-primary, #e6edf3);
    font-family:
      -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
  }

  /* 透明窗口的内容区轮廓：不参与布局，始终压在内容之上 */
  .conflict-window::after {
    content: "";
    position: fixed;
    inset: 0;
    border: 0.5px solid rgba(255, 255, 255, 0.09);
    border-radius: 16px;
    pointer-events: none;
    z-index: 100000;
  }
  .cw-error {
    background: var(--danger-bg);
    border: 1px solid rgba(var(--error-rgb), 0.25);
    border-radius: 6px;
    padding: 8px 12px;
    color: var(--color-error);
    white-space: pre-wrap;
    font-size: 12px;
    margin: 12px;
  }
  .cw-loading {
    color: var(--text-muted, #6e7681);
    padding: 16px;
  }
  .cw-notice {
    background: rgba(var(--cyan-rgb), 0.12);
    border: 1px solid rgba(var(--cyan-rgb), 0.3);
    border-radius: 6px;
    padding: 8px 12px;
    color: var(--text-primary, #e6edf3);
    font-size: 12.5px;
    margin: 12px 12px 0;
  }
  .cw-stale {
    display: flex;
    align-items: center;
    gap: 10px;
    background: rgba(var(--warn-rgb), 0.12);
    border: 1px solid rgba(var(--warn-rgb), 0.35);
    border-radius: 6px;
    padding: 8px 12px;
    color: var(--text-primary, #e6edf3);
    font-size: 12.5px;
    margin: 12px 12px 0;
  }
  .cw-stale span {
    flex: 1;
  }
  .cw-stale-btn {
    flex-shrink: 0;
    padding: 4px 12px;
    border-radius: 5px;
    border: 1px solid var(--border-default, #30363d);
    background: var(--bg-surface, #161b22);
    color: var(--text-primary, #e6edf3);
    font-size: 12px;
    cursor: pointer;
  }
  .cw-stale-btn:hover {
    border-color: var(--accent-cyan);
  }
</style>

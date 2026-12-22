<script lang="ts">
  // 冲突解决编排(两段式,对标 WebStorm):
  //  ① 清单页:三列表格(名称 | 您的更改 | 他人的更改)+ 右侧动作区,
  //     改/删·二进制直接「接受您的/他们的」整文件取舍,内容冲突点「合并…」下钻。
  //  ② 编辑页:MergeEditor 三栏逐冲突解决,顶部「← 返回列表」。
  //  底部继续/放弃整合。
  import { invoke } from "@tauri-apps/api/core";
  import { ask } from "@tauri-apps/plugin-dialog";
  import { onDestroy, onMount } from "svelte";
  import MergeEditor from "$lib/MergeEditor.svelte";
  import {
    canUndoKind,
    displayConflictKind,
    isContentKind,
    localIsTheirs,
    resolveCommandFor,
  } from "$lib/conflictState";
  import type {
    ConflictFile,
    ConflictKind,
    IntegrationKind,
    StashRef,
  } from "$lib/gitTypes";

  let {
    path,
    conflictFiles,
    autostash = null,
    initialFile,
    integrationKind,
    restoreWarning,
    onContinue,
    onAbort,
    onReload,
    onDirtyChange,
    onResolvedPathsChange,
    opBusy = $bindable(false),
  }: {
    path: string;
    conflictFiles: ConflictFile[];
    autostash?: StashRef | null;
    initialFile?: string; // 打开时定位到的文件
    integrationKind: IntegrationKind;
    restoreWarning?: string | null;
    onContinue: () => Promise<void>;
    onAbort: () => Promise<void>;
    // 重新探测冲突态(外部改动后手动刷新);宿主负责未写入取舍的确认。
    onReload?: () => Promise<void>;
    // 有未写入的取舍时上报宿主窗口,供关窗 / 切换上下文前确认。
    onDirtyChange?: (dirty: boolean) => void;
    // 上报本窗口已解决的文件路径集合,供宿主 probeStale 避免误报。
    onResolvedPathsChange?: (paths: Set<string>) => void;
    // 清单操作、编辑器写入和确认共用,宿主切换上下文前也要检查。
    opBusy?: boolean;
  } = $props();

  let stashRestore = $derived(integrationKind === "None");
  let canAbort = $derived(
    !stashRestore || !!autostash || conflictFiles.length > 0,
  );
  let reversed = $derived(localIsTheirs(integrationKind, !!autostash));
  let localLabel = $derived(
    integrationKind === "Rebase"
      ? "本地提交"
      : reversed
        ? "本地储藏"
        : stashRestore
          ? "当前工作区"
          : "本地",
  );
  let incomingLabel = $derived(
    integrationKind === "Rebase"
      ? "变基目标"
      : reversed
        ? "更新后版本"
        : "传入",
  );

  interface FileState {
    path: string;
    kind: ConflictKind;
    written: boolean;
    resolving: boolean; // 解决动作进行中:屏蔽连点竞态
    error: string;
  }

  let fileStates = $state<FileState[]>([]);
  let activeFile = $state(0);
  // 清单多选(⌘/Ctrl+点击):用于批量接受一侧。
  let selectedIdx = $state<number[]>([]);
  // Shift+点击 连选锚点:普通/⌘/Ctrl 点击时更新,Shift+点击保持不动。
  let lastClickedIdx = $state(-1);
  let view = $state<"list" | "editor">("list");
  let loading = $state(true);
  let globalError = $state("");
  // 仓库级操作互斥:避免跨文件并发 resolve / undoOne 确认挂起期间继续整合踩 index.lock。
  let finishing = $state(false);
  let anyBusy = $derived(
    finishing || opBusy || fileStates.some((fs) => fs.resolving),
  );

  onMount(() => {
    // 直接复用父级 repo_conflict_state 返回的 kind,不再发起易失败的二次请求并静默降级 BothModified。
    fileStates = conflictFiles.map((cf) => ({
      path: cf.path,
      kind: cf.kind,
      written: false,
      resolving: false,
      error: "",
    }));
    const wanted = initialFile
      ? fileStates.findIndex((s) => s.path === initialFile)
      : -1;
    if (wanted >= 0) {
      activeFile = wanted;
      // 指定文件且为内容冲突 → 直接进编辑页(保留"点文件即编辑")。
      if (isContentKind(fileStates[wanted].kind)) view = "editor";
    } else {
      activeFile = 0;
    }
    loading = false;
  });

  $effect(() => {
    onResolvedPathsChange?.(
      new Set(fileStates.filter((fs) => fs.written).map((fs) => fs.path)),
    );
  });

  let currentFile = $derived(fileStates[activeFile]);
  // 空列表 = 冲突已在别处解完(解决后没点继续就关窗 / 在终端里解的),
  // 此时整合仍未完成,必须放行「继续整合」,否则用户只剩「放弃」一条路。
  let allWritten = $derived(fileStates.every((fs) => fs.written));
  let pendingCount = $derived(fileStates.filter((fs) => !fs.written).length);
  let resolvedCount = $derived(fileStates.filter((fs) => fs.written).length);
  let contentFileCount = $derived(
    fileStates.filter((fs) => isContentKind(fs.kind)).length,
  );
  // 除当前编辑文件外,是否还有未写入的内容冲突文件(供「写入并下一个」)。
  let hasNextPending = $derived(
    fileStates.some(
      (fs, i) => i !== activeFile && !fs.written && isContentKind(fs.kind),
    ),
  );

  // ── 展示辅助 ──
  function repoName(): string {
    return path.split("/").filter(Boolean).pop() ?? path;
  }
  function fileName(p: string): string {
    return p.split("/").pop() ?? p;
  }
  function fileDir(p: string): string {
    const parts = p.split("/");
    parts.pop();
    return parts.length ? parts.join("/") : repoName();
  }
  function fileIcon(fs: FileState): string {
    if (fs.written) return "✓";
    if (fs.kind === "Binary" || fs.kind === "Submodule") return "⬡";
    if (fs.kind === "Symlink") return "↗";
    if (
      fs.kind === "ModifyDelete" ||
      fs.kind === "DeleteModify" ||
      fs.kind === "AddedByUs" ||
      fs.kind === "AddedByThem" ||
      fs.kind === "BothDeleted"
    )
      return "⊘";
    return "◆";
  }

  type Cell = { text: string; tone: "mod" | "del" | "add" };
  function statuses(k: ConflictKind): { yours: Cell; theirs: Cell } {
    switch (displayConflictKind(k, reversed)) {
      case "ModifyDelete":
        return {
          yours: { text: "已修改", tone: "mod" },
          theirs: { text: "已删除", tone: "del" },
        };
      case "DeleteModify":
        return {
          yours: { text: "已删除", tone: "del" },
          theirs: { text: "已修改", tone: "mod" },
        };
      case "AddedByUs":
        return {
          yours: { text: "已添加", tone: "add" },
          theirs: { text: "未存在", tone: "del" },
        };
      case "AddedByThem":
        return {
          yours: { text: "未存在", tone: "del" },
          theirs: { text: "已添加", tone: "add" },
        };
      case "BothDeleted":
        return {
          yours: { text: "已删除", tone: "del" },
          theirs: { text: "已删除", tone: "del" },
        };
      case "AddAdd":
        return {
          yours: { text: "已添加", tone: "add" },
          theirs: { text: "已添加", tone: "add" },
        };
      case "Binary":
        return {
          yours: { text: "已修改(二进制/非UTF-8)", tone: "mod" },
          theirs: { text: "已修改(二进制/非UTF-8)", tone: "mod" },
        };
      case "Submodule":
        return {
          yours: { text: "子模块指针", tone: "mod" },
          theirs: { text: "子模块指针", tone: "mod" },
        };
      case "Symlink":
        return {
          yours: { text: "符号链接", tone: "mod" },
          theirs: { text: "符号链接", tone: "mod" },
        };
      default:
        return {
          yours: { text: "已修改", tone: "mod" },
          theirs: { text: "已修改", tone: "mod" },
        };
    }
  }

  // ── 解决动作 ──
  function advanceToNextPending() {
    const next = fileStates.findIndex((f) => !f.written);
    if (next >= 0) activeFile = next;
  }

  // 操作完成后原位置可能已经换成另一个文件或动作,防止双击的第二下误操作。
  let actionsPaused = $state(false);
  let resumeActions: ReturnType<typeof setTimeout>;
  function pauseActions() {
    actionsPaused = true;
    clearTimeout(resumeActions);
    resumeActions = setTimeout(() => (actionsPaused = false), 250);
  }
  onDestroy(() => clearTimeout(resumeActions));

  // 内容冲突文件索引(编辑页上下切换只在可逐行合并的文件之间循环)。
  function contentFileIndices(): number[] {
    const out: number[] = [];
    for (let i = 0; i < fileStates.length; i++) {
      if (isContentKind(fileStates[i].kind)) out.push(i);
    }
    return out;
  }

  // 整文件取一侧:按冲突类型映射到对应后端命令。成功返回 true。
  // resolving 守卫防止单文件连点竞态;外层调用者通过 opBusy 保证仓库级串行。
  async function acceptSide(
    i: number,
    side: "yours" | "theirs",
  ): Promise<boolean> {
    const fs = fileStates[i];
    if (!fs || fs.written || fs.resolving) return false;
    const { cmd, extra } = resolveCommandFor(fs.kind, side, reversed);
    fs.resolving = true;
    try {
      await invoke(cmd, { path, filePath: fs.path, ...extra });
      fs.written = true;
      fs.error = "";
      return true;
    } catch (e) {
      fs.error = String(e);
      return false;
    } finally {
      fs.resolving = false;
    }
  }

  // 单文件取一侧(右侧动作区按钮):仓库级互斥,清掉上一次的批量汇总再动手。
  async function acceptOne(i: number, side: "yours" | "theirs") {
    if (anyBusy) return;
    opBusy = true;
    try {
      globalError = "";
      await acceptSide(i, side);
      if (fileStates[i]?.written) {
        advanceToNextPending();
        pauseActions();
      }
    } finally {
      opBusy = false;
    }
  }

  // 撤销一次已解决:git 重放合并,文件回到冲突态重新选。
  // 入口(含 ask() 确认之前)即置仓库级互斥,防止连点双发或挂起时按 c 并发 continue。
  async function undoOne(i: number) {
    const fs = fileStates[i];
    if (!fs || !fs.written || anyBusy) return;
    opBusy = true;
    try {
      const ok = await ask(
        `撤销「${fileName(fs.path)}」的解决结果?\n该文件会回到冲突态重新选,工作区里这个文件当前的内容(含手工编辑)将被冲突标记覆盖。`,
        { title: "撤销解决", kind: "warning" },
      );
      if (!ok) return;
      globalError = "";
      fs.resolving = true;
      try {
        await invoke("unresolve_conflict", { path, filePath: fs.path });
        fs.written = false;
        fs.error = "";
        activeFile = i;
        pauseActions();
      } catch (e) {
        fs.error = String(e);
      } finally {
        fs.resolving = false;
      }
    } finally {
      opBusy = false;
    }
  }

  // 批量接受一侧:对选中的文件串行 resolve(避免并发踩);不可逆,二次确认。
  async function acceptBatch(side: "yours" | "theirs") {
    if (anyBusy) return;
    const idxs = selectedIdx.filter((i) => {
      const f = fileStates[i];
      return f && !f.written && !f.resolving;
    });
    if (idxs.length === 0) {
      selectedIdx = [];
      lastClickedIdx = -1;
      return;
    }
    opBusy = true;
    try {
      const label = side === "yours" ? localLabel : incomingLabel;
      const ok = await ask(
        `对选中的 ${idxs.length} 个文件统一接受${label}更改?\n这会用整份文件覆盖取舍结果;选错了可以逐个「撤销解决」重来(改/删/单侧类除外)。`,
        { title: "批量解决", kind: "warning" },
      );
      if (!ok) return;
      globalError = "";
      const failed: string[] = [];
      for (const i of idxs) {
        if (!(await acceptSide(i, side))) {
          failed.push(`· ${fileStates[i].path}:${fileStates[i].error}`);
        }
      }
      selectedIdx = [];
      lastClickedIdx = -1;
      pauseActions();
      // 逐行的 error 只有选中那行会渲染,批量失败必须汇总出来,否则静默失败。
      if (failed.length > 0) {
        globalError = `${failed.length} / ${idxs.length} 个文件解决失败:\n${failed.join("\n")}`;
      }
    } finally {
      opBusy = false;
    }
  }

  function openMerge(i: number) {
    const fs = fileStates[i];
    if (anyBusy || !fs || !isContentKind(fs.kind)) return;
    activeFile = i;
    view = "editor";
  }

  function selectRow(i: number) {
    activeFile = i;
  }

  function isSelected(i: number): boolean {
    return selectedIdx.includes(i);
  }
  function toggleSel(i: number) {
    selectedIdx = isSelected(i)
      ? selectedIdx.filter((x) => x !== i)
      : [...selectedIdx, i];
  }
  // ⌘/Ctrl+点击 多选;Shift+点击 从锚点连选区间;普通点击 清多选并激活当前行。
  function rowClick(i: number, e: MouseEvent) {
    if (anyBusy) return;
    actionsPaused = false;
    if (
      e.shiftKey &&
      lastClickedIdx >= 0 &&
      lastClickedIdx < fileStates.length
    ) {
      const a = Math.min(lastClickedIdx, i);
      const b = Math.max(lastClickedIdx, i);
      const range: number[] = [];
      for (let k = a; k <= b; k++) range.push(k);
      if (e.metaKey || e.ctrlKey) {
        selectedIdx = [...new Set([...selectedIdx, ...range])].sort(
          (x, y) => x - y,
        );
      } else {
        selectedIdx = range;
      }
      return;
    }
    if (e.metaKey || e.ctrlKey) {
      toggleSel(i);
    } else {
      selectedIdx = [];
      selectRow(i);
    }
    lastClickedIdx = i;
  }
  function clearSel() {
    selectedIdx = [];
    lastClickedIdx = -1;
  }
  function selectAllPending() {
    selectedIdx = fileStates.flatMap((fs, i) => (fs.written ? [] : [i]));
    lastClickedIdx = -1;
  }

  function markWritten(writtenPath: string) {
    const fs = fileStates.find((f) => f.path === writtenPath);
    if (fs) {
      fs.written = true;
      fs.error = "";
    }
  }

  function onEditorWritten(writtenPath: string) {
    markWritten(writtenPath);
    if (view !== "editor" || currentFile?.path !== writtenPath) return;
    backToList();
    advanceToNextPending();
  }

  function nextPendingContentIndex(afterIdx: number): number {
    for (let step = 1; step <= fileStates.length; step++) {
      const i = (afterIdx + step) % fileStates.length;
      const fs = fileStates[i];
      if (fs && !fs.written && isContentKind(fs.kind)) return i;
    }
    return -1;
  }

  // 写入并下一个:标记已解决后直接打开下一个待解决内容冲突文件,没有则返回列表。
  function onEditorWrittenAndNext(writtenPath: string) {
    markWritten(writtenPath);
    if (view !== "editor" || currentFile?.path !== writtenPath) return;
    const writtenIdx = fileStates.findIndex((f) => f.path === writtenPath);
    const next = nextPendingContentIndex(
      writtenIdx >= 0 ? writtenIdx : activeFile,
    );
    if (next >= 0) {
      editorDirty = false;
      activeFile = next;
      return;
    }
    backToList();
    advanceToNextPending();
  }

  // 编辑器是否有未写入的取舍(返回列表 / 关窗前确认)。
  let editorDirty = $state(false);
  // 只有停在编辑页时未写入的取舍才算"会丢东西";回到清单页即视为已放弃。
  $effect(() => {
    onDirtyChange?.(view === "editor" && editorDirty);
  });

  function backToList() {
    editorDirty = false;
    view = "list";
  }

  // 编辑页离开前确认(返回列表 / 切换文件共用):有未写入取舍时先询问。
  async function confirmEditorLeave(message: string): Promise<boolean> {
    if (anyBusy) return false;
    if (!editorDirty) return true;
    opBusy = true;
    try {
      return await ask(message, { title: "未保存", kind: "warning" });
    } finally {
      opBusy = false;
    }
  }

  // 编辑页返回列表:若有未写入的取舍,确认后再返回(防丢决策状态)。
  async function tryBack() {
    if (
      !(await confirmEditorLeave(
        "当前文件的选择尚未写入,确定返回列表?未写入的取舍将丢弃。",
      ))
    )
      return;
    backToList();
  }

  // 编辑页上下切换:在内容冲突文件之间循环,切换前同样确认未写入取舍。
  async function switchContentFile(dir: 1 | -1) {
    if (anyBusy) return;
    const list = contentFileIndices();
    if (list.length < 2) return;
    const pos = list.indexOf(activeFile);
    const next =
      pos < 0
        ? dir === 1
          ? list[0]
          : list[list.length - 1]
        : list[(pos + dir + list.length) % list.length];
    if (next === activeFile) return;
    const ok = await confirmEditorLeave(
      "当前文件的选择尚未写入,确定切换到其他冲突文件?未写入的取舍将丢弃。",
    );
    if (!ok) return;
    editorDirty = false;
    activeFile = next;
  }

  // ── 继续 / 放弃:仓库级互斥守卫,双击或撤销期间不会并发跑 commit / rebase --continue ──
  async function runContinue() {
    if (anyBusy || !allWritten) return;
    finishing = true;
    try {
      await onContinue();
    } finally {
      finishing = false;
    }
  }
  async function runAbort() {
    if (anyBusy || !canAbort) return;
    finishing = true;
    try {
      await onAbort();
    } finally {
      finishing = false;
    }
  }

  // ── 键盘:清单导航 / 继续 / 放弃;编辑页 Esc 返回 ──
  function handleKey(e: KeyboardEvent) {
    if (loading || anyBusy || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target as HTMLElement | null;
    if (
      t &&
      (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable)
    )
      return;
    if (view === "editor") {
      if (e.key === "Escape") {
        // 与「← 返回列表」同语义:有未写入的取舍要先确认,不能静默丢。
        void tryBack();
        e.preventDefault();
      }
      return;
    }
    let handled = true;
    switch (e.key) {
      case "ArrowDown":
      case "n":
        if (activeFile < fileStates.length - 1) activeFile++;
        break;
      case "ArrowUp":
      case "p":
        if (activeFile > 0) activeFile--;
        break;
      case "Enter":
        if (currentFile && isContentKind(currentFile.kind))
          openMerge(activeFile);
        break;
      case "c":
        void runContinue();
        break;
      case "x":
        void runAbort();
        break;
      default:
        handled = false;
    }
    if (handled) e.preventDefault();
  }
</script>

<svelte:window onkeydown={handleKey} />

<div class="conflict-view">
  {#if globalError}
    <pre class="cv-error">{globalError}</pre>
  {/if}

  {#if loading}
    <p class="cv-status">加载冲突文件…</p>
  {:else if view === "editor" && currentFile}
    <!-- 编辑页:三栏合并 -->
    <div class="ed-bar">
      <button
        class="btn-nav"
        disabled={anyBusy}
        onclick={tryBack}
        aria-label="返回文件列表">← 返回列表</button
      >
      <button
        class="btn-nav"
        disabled={anyBusy || contentFileCount < 2}
        onclick={() => void switchContentFile(-1)}
        title="上一个内容冲突文件">← 上一个</button
      >
      <span class="ed-path" title={currentFile.path}>{currentFile.path}</span>
      <button
        class="btn-nav"
        disabled={anyBusy || contentFileCount < 2}
        onclick={() => void switchContentFile(1)}
        title="下一个内容冲突文件">下一个 →</button
      >
      {#if pendingCount > 0}
        <span class="cv-hint">还有 {pendingCount} 个待解决</span>
      {/if}
    </div>
    {#if currentFile.error}
      <pre class="cv-error">{currentFile.error}</pre>
    {/if}
    <div class="ed-main">
      {#key currentFile.path}
        <MergeEditor
          {path}
          file={currentFile.path}
          {reversed}
          {localLabel}
          {incomingLabel}
          {hasNextPending}
          bind:busy={opBusy}
          onWritten={onEditorWritten}
          onWrittenAndNext={onEditorWrittenAndNext}
          onDirtyChange={(d) => (editorDirty = d)}
        />
      {/key}
    </div>
  {:else}
    <!-- 清单页 -->
    <div class="cf-head-text">
      <h2 class="cf-title">冲突</h2>
      <p class="cf-sub">
        {#if fileStates.length === 0}
          冲突文件已全部处理。请点下方{stashRestore
            ? "「完成还原」"
            : "「继续整合」"}。
        {:else if stashRestore && autostash}
          还原时发生冲突。左侧是本地储藏，右侧是更新后的版本。
        {:else if stashRestore}
          工作区有未合并的文件。左侧是当前工作区，右侧是正在应用的版本。
        {:else if integrationKind === "Rebase"}
          变基时发生冲突。左侧是正在重放的本地提交，右侧是变基目标。
        {:else}
          检测到合并冲突。请先解决这些冲突,然后再继续。
        {/if}
      </p>
      {#if fileStates.length > 0}
        <p class="cf-tip">
          提示:按住 ⌘(Mac)/ Ctrl(Win)
          点击文件可多选,Shift+点击可连续选择一段范围,右侧批量接受一侧。
        </p>
      {/if}
    </div>

    {#if fileStates.length > 1}
      <div
        class="cf-progress-wrap"
        title={`${resolvedCount}/${fileStates.length} 个文件已解决`}
      >
        <div class="cf-progress">
          <div
            class="cf-progress-bar"
            style={`width:${(resolvedCount / fileStates.length) * 100}%`}
          ></div>
        </div>
        <span class="cf-progress-text"
          >{resolvedCount} / {fileStates.length}</span
        >
      </div>
    {/if}

    <div class="cf-layout">
      <div class="cf-table">
        <div class="cf-row cf-row-head">
          <span class="cf-c-name">名称</span>
          <span class="cf-c-st">您的更改 ({localLabel})</span>
          <span class="cf-c-st">他人的更改 ({incomingLabel})</span>
        </div>
        <div class="cf-body">
          {#if fileStates.length === 0}
            <p class="cf-empty">冲突列表为空 ✓</p>
          {/if}
          {#each fileStates as fs, i (fs.path)}
            {@const st = statuses(fs.kind)}
            <button
              class="cf-row"
              class:sel={i === activeFile}
              class:row-sel={isSelected(i)}
              class:done={fs.written}
              disabled={anyBusy}
              onclick={(e) => rowClick(i, e)}
              ondblclick={() => openMerge(i)}
            >
              <span class="cf-c-name" title={fs.path}>
                <span class="cf-icon" aria-hidden="true"
                  >{isSelected(i) ? "☑" : fileIcon(fs)}</span
                >
                <span class="cf-fn">{fileName(fs.path)}</span>
                <span class="cf-dir">{fileDir(fs.path)}</span>
              </span>
              {#if fs.written}
                <span class="cf-c-st cf-done-tag">已解决</span>
                <span class="cf-c-st"></span>
              {:else if fs.error}
                <span class="cf-c-st cf-fail-tag" title={fs.error}
                  >解决失败</span
                >
                <span class="cf-c-st"></span>
              {:else}
                <span class="cf-c-st cf-st-{st.yours.tone}"
                  >{st.yours.text}</span
                >
                <span class="cf-c-st cf-st-{st.theirs.tone}"
                  >{st.theirs.text}</span
                >
              {/if}
            </button>
          {/each}
        </div>
      </div>

      <aside class="cf-actions" inert={actionsPaused}>
        {#if pendingCount >= 2}
          <button
            class="btn-act"
            disabled={anyBusy}
            onclick={selectAllPending}
            title={`选中全部 ${pendingCount} 个待解决文件`}>全选待解决</button
          >
        {/if}
        {#if selectedIdx.length > 0}
          <p class="cf-act-note">已选 {selectedIdx.length} 个文件</p>
          <button
            class="btn-act"
            disabled={anyBusy}
            onclick={() => acceptBatch("yours")}
          >
            接受您的({selectedIdx.length})
          </button>
          <button
            class="btn-act"
            disabled={anyBusy}
            onclick={() => acceptBatch("theirs")}
          >
            接受他们的({selectedIdx.length})
          </button>
          <button class="btn-act" disabled={anyBusy} onclick={clearSel}
            >取消选择</button
          >
          <p class="cf-act-hint">
            整文件取舍;选错了可以逐个「撤销解决」重来(改/删/单侧类除外)。
          </p>
        {:else if currentFile}
          {#if currentFile.written}
            <p class="cf-act-note">「{fileName(currentFile.path)}」已解决 ✓</p>
            {#if canUndoKind(currentFile.kind)}
              <button
                class="btn-act"
                disabled={anyBusy}
                onclick={() => undoOne(activeFile)}
                title="回到冲突态重新选(工作区该文件会被冲突标记覆盖)"
              >
                撤销解决
              </button>
              {#if isContentKind(currentFile.kind)}
                <button
                  class="btn-act btn-act-merge"
                  disabled={anyBusy}
                  onclick={() => openMerge(activeFile)}
                  title="再次编辑这个文件的最终内容"
                >
                  再次编辑…
                </button>
              {/if}
            {:else}
              <p class="cf-act-hint">
                该类型冲突缺少完整双侧版本,无法撤销;
                如需改主意,只能放弃整合后重来。
              </p>
            {/if}
          {:else if currentFile.kind === "BothDeleted"}
            <button
              class="btn-act"
              disabled={anyBusy}
              onclick={() => acceptOne(activeFile, "yours")}
            >
              确认删除（接受双方删除）
            </button>
            <p class="cf-act-hint">双方均已删除或重命名移除该路径。</p>
          {:else}
            <button
              class="btn-act"
              disabled={anyBusy}
              onclick={() => acceptOne(activeFile, "yours")}
            >
              接受您的更改
            </button>
            <button
              class="btn-act"
              disabled={anyBusy}
              onclick={() => acceptOne(activeFile, "theirs")}
            >
              接受他们的
            </button>
            <button
              class="btn-act btn-act-merge"
              disabled={!isContentKind(currentFile.kind) || anyBusy}
              onclick={() => openMerge(activeFile)}
              title={isContentKind(currentFile.kind)
                ? "打开三栏合并编辑器"
                : "该类型无法逐行合并,请用上方按钮整文件取舍"}
            >
              合并…
            </button>
          {/if}
        {/if}
      </aside>
    </div>

    {#if currentFile?.error}
      <pre class="cv-error">{currentFile.error}</pre>
    {/if}

    <!-- 底部操作 -->
    <div class="bottom-actions">
      <button
        class="btn-primary"
        disabled={!allWritten || anyBusy}
        onclick={runContinue}
        title={stashRestore
          ? restoreWarning || !autostash
            ? "完成还原并保留 stash"
            : "完成还原并清理本次自动储藏"
          : "所有冲突文件已解决后,完成本次整合"}
      >
        {finishing ? "处理中…" : stashRestore ? "完成还原" : "继续整合"}
      </button>
      <button
        class="btn-danger"
        disabled={anyBusy || !canAbort}
        onclick={runAbort}
        title={stashRestore
          ? "放弃还原,回到整合后状态(改动保留在 stash)"
          : "放弃整合,回到整合前的状态"}
      >
        {stashRestore ? "放弃还原" : "放弃整合 (abort)"}
      </button>
      {#if onReload}
        <button
          class="btn-plain"
          disabled={anyBusy}
          onclick={() => void onReload?.()}
          title="重新探测冲突态(在终端或别处改动过之后)"
        >
          刷新
        </button>
      {/if}
      {#if !allWritten}
        <span class="cv-hint">还有 {pendingCount} 个文件未解决</span>
      {:else}
        <span class="cv-ok">全部已解决 ✓</span>
      {/if}
    </div>
  {/if}
</div>

<style>
  .conflict-view {
    display: flex;
    flex-direction: column;
    height: 100%;
    box-sizing: border-box;
    padding: 14px 18px;
    font-size: 13px;
  }
  .cv-error {
    background: var(--danger-bg);
    border: 1px solid rgba(var(--error-rgb), 0.25);
    border-radius: 6px;
    padding: 8px 12px;
    color: var(--color-error);
    white-space: pre-wrap;
    font-size: 12px;
    margin: 0 0 10px;
  }
  .cv-status {
    color: var(--text-muted);
  }

  /* ── 清单页 ── */
  .cf-head-text {
    flex-shrink: 0;
    margin-bottom: 12px;
  }
  .cf-progress-wrap {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 12px;
    flex-shrink: 0;
  }
  .cf-progress {
    position: relative;
    flex: 1;
    height: 8px;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    overflow: hidden;
  }
  .cf-progress-bar {
    position: absolute;
    inset: 0 auto 0 0;
    background: linear-gradient(90deg, var(--accent-neon), var(--accent-cyan));
    transition: width 0.25s ease;
  }
  .cf-progress-text {
    font-size: 12px;
    color: var(--text-secondary);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .cf-title {
    margin: 0 0 4px;
    font-size: 16px;
    font-weight: 600;
    color: var(--text-primary);
  }
  .cf-sub {
    margin: 0;
    color: var(--text-secondary);
    font-size: 12.5px;
  }
  .cf-tip {
    margin: 4px 0 0;
    color: var(--text-muted);
    font-size: 11.5px;
  }

  .cf-layout {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 14px;
    margin-bottom: 12px;
  }

  .cf-table {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border-default);
    border-radius: 8px;
    overflow: hidden;
    background: var(--bg-elevated);
  }
  .cf-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .cf-empty {
    color: var(--text-muted);
    text-align: center;
    padding: 24px 12px;
    margin: 0;
  }
  .cf-row {
    display: grid;
    grid-template-columns: 1fr 150px 150px;
    align-items: center;
    width: 100%;
    box-sizing: border-box;
    gap: 8px;
    padding: 7px 12px;
    text-align: left;
    background: transparent;
    border: none;
    border-bottom: 1px solid var(--border-default);
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 13px;
    font-family: inherit;
  }
  .cf-row-head {
    cursor: default;
    background: var(--bg-surface);
    color: var(--text-muted);
    font-size: 11.5px;
    text-transform: none;
    position: sticky;
    top: 0;
    z-index: 1;
  }
  .cf-body .cf-row:hover {
    background: var(--bg-surface);
  }
  .cf-body .cf-row.sel {
    background: rgba(var(--cyan-rgb), 0.14);
    box-shadow: inset 2px 0 0 var(--accent-cyan);
  }
  .cf-body .cf-row.row-sel {
    background: rgba(var(--warn-soft-rgb), 0.1);
  }
  .cf-body .cf-row.done {
    opacity: 0.65;
  }
  .cf-c-name {
    display: flex;
    align-items: baseline;
    gap: 7px;
    min-width: 0;
    overflow: hidden;
  }
  .cf-icon {
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .cf-row.done .cf-icon {
    color: var(--accent-neon);
  }
  .cf-fn {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--text-primary);
    white-space: nowrap;
  }
  .cf-dir {
    color: var(--text-muted);
    font-size: 11.5px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .cf-c-st {
    font-size: 12.5px;
  }
  .cf-st-mod {
    color: var(--accent-gold);
  }
  .cf-st-del {
    color: var(--color-error);
  }
  .cf-st-add {
    color: var(--accent-neon);
  }
  .cf-done-tag {
    color: var(--accent-neon);
    font-weight: 600;
  }
  .cf-fail-tag {
    color: var(--color-error);
    font-weight: 600;
  }

  /* 右侧动作区(对标 WebStorm 右栏) */
  .cf-actions {
    flex-shrink: 0;
    width: 168px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .cf-act-note {
    margin: 0 0 4px;
    color: var(--accent-neon);
    font-size: 12.5px;
  }
  .cf-act-hint {
    margin: 0;
    color: var(--text-muted);
    font-size: 11.5px;
    line-height: 1.5;
  }
  .btn-act {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    color: var(--text-primary);
    cursor: pointer;
    font-size: 13px;
    padding: 7px 12px;
    text-align: center;
    font-family: inherit;
  }
  .btn-act:hover:not(:disabled) {
    background: var(--border-default);
  }
  .btn-act:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .btn-act-merge {
    background: var(--accent-cyan);
    border-color: var(--accent-cyan);
    color: #fff;
    font-weight: 500;
  }
  .btn-act-merge:hover:not(:disabled) {
    background: var(--cyan-strong);
  }

  /* ── 编辑页 ── */
  .ed-bar {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 10px;
    flex-shrink: 0;
  }
  .ed-path {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 13px;
    color: var(--text-primary);
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ed-main {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }

  .btn-nav {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 12px;
    padding: 4px 12px;
    flex-shrink: 0;
  }
  .btn-nav:hover {
    background: var(--border-default);
  }
  .btn-nav:disabled {
    opacity: 0.4;
    cursor: default;
  }

  /* ── 底部操作 ── */
  .bottom-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    border-top: 1px solid var(--border-default);
    padding-top: 12px;
    flex-shrink: 0;
  }
  .btn-primary {
    background: var(--accent-cyan);
    border: none;
    border-radius: 6px;
    color: #fff;
    padding: 6px 16px;
    font-size: 13px;
    cursor: pointer;
  }
  .btn-primary:hover:not(:disabled) {
    background: var(--cyan-strong);
  }
  .btn-primary:disabled {
    opacity: 0.4;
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
  .btn-danger:hover:not(:disabled) {
    background: rgba(var(--error-rgb), 0.25);
  }
  .btn-danger:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .btn-plain {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    color: var(--text-primary);
    padding: 6px 14px;
    font-size: 13px;
    cursor: pointer;
  }
  .btn-plain:hover:not(:disabled) {
    border-color: var(--accent-cyan);
  }
  .btn-plain:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .cv-hint {
    color: var(--text-muted);
    font-size: 12px;
  }
  .cv-ok {
    color: var(--accent-neon);
    font-size: 12px;
  }
</style>

<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import type { Snippet } from "svelte";
  import {
    computeFileMarks,
    diffStats,
    isDeletedFileDiff,
    type FileDiff,
  } from "./diffTree";

  let {
    files,
    currentIndex,
    repoPath,
    revision = null,
    renderDiff,
    onSelectIndex,
    onClose,
    onFileHistory,
    onBlame,
  }: {
    files: FileDiff[];
    currentIndex: number;
    repoPath?: string;
    revision?: string | null;
    renderDiff: Snippet<[FileDiff]>;
    onSelectIndex: (index: number) => void;
    onClose: () => void;
    onFileHistory?: (filePath: string) => void;
    onBlame?: (filePath: string) => void;
  } = $props();

  type ViewMode = "diff" | "full";
  type FullFileData = {
    lines: string[];
    binary: boolean;
    deleted: boolean;
    truncated: boolean;
    error: string;
  };

  const MAX_LINES = 5000;

  let mode = $state<ViewMode>("diff");
  let fullLoading = $state(false);
  let fullData = $state<FullFileData | null>(null);
  let expanded = $state<string | null>(null);
  let anchorCursor = $state(0);
  let bodyEl = $state<HTMLDivElement | null>(null);

  const fullCache = new Map<string, FullFileData>();
  let loadSeq = 0;

  let currentFile = $derived(files[currentIndex]);
  let stats = $derived(
    currentFile ? diffStats(currentFile) : { added: 0, removed: 0 },
  );
  let marks = $derived(
    currentFile
      ? computeFileMarks(currentFile)
      : { lineMarks: new Map(), deletedAt: new Map(), changeAnchors: [] },
  );

  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return {
      destroy() {
        node.remove();
      },
    };
  }

  function isEditableTarget(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) return false;
    const tag = target.tagName;
    return (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      target.isContentEditable
    );
  }

  function handleWindowKeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose();
      return;
    }
    if (e.ctrlKey || e.metaKey || e.altKey || isEditableTarget(e.target))
      return;
    if (files.length <= 1) return;
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      goPrev();
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      goNext();
    }
  }

  function goPrev() {
    if (currentIndex > 0) onSelectIndex(currentIndex - 1);
  }

  function goNext() {
    if (currentIndex < files.length - 1) onSelectIndex(currentIndex + 1);
  }

  function toggle(key: string) {
    expanded = expanded === key ? null : key;
  }

  function onActivate(e: KeyboardEvent, fn: () => void) {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      fn();
    }
  }

  function jumpNextChange() {
    const anchors = marks.changeAnchors;
    if (!bodyEl || anchors.length === 0) return;
    const idx = anchorCursor % anchors.length;
    const targetAnchor = anchors[idx];
    anchorCursor = (idx + 1) % anchors.length;
    const el = bodyEl.querySelector<HTMLElement>(
      `[data-anchor="${targetAnchor}"]`,
    );
    if (el) el.scrollIntoView({ block: "center" });
  }

  async function loadFullFile(file: FileDiff, targetRepo: string) {
    const key = `${revision ?? "WORKTREE"}:${file.path}`;
    const cached = fullCache.get(key);
    if (cached) {
      fullData = cached;
      fullLoading = false;
      return;
    }
    const seq = ++loadSeq;
    fullLoading = true;
    fullData = null;

    if (file.binary) {
      const data: FullFileData = {
        lines: [],
        binary: true,
        deleted: false,
        truncated: false,
        error: "",
      };
      fullCache.set(key, data);
      if (seq === loadSeq) {
        fullData = data;
        fullLoading = false;
      }
      return;
    }

    if (isDeletedFileDiff(file)) {
      const data: FullFileData = {
        lines: [],
        binary: false,
        deleted: true,
        truncated: false,
        error: "",
      };
      fullCache.set(key, data);
      if (seq === loadSeq) {
        fullData = data;
        fullLoading = false;
      }
      return;
    }

    try {
      const content = revision
        ? await invoke<string>("repo_cat_file", {
            path: targetRepo,
            revision,
            filePath: file.path,
          })
        : await invoke<string>("read_repo_file", {
            path: targetRepo,
            filePath: file.path,
          });
      if (seq !== loadSeq) return;
      if (content.includes("\u0000")) {
        const data: FullFileData = {
          lines: [],
          binary: true,
          deleted: false,
          truncated: false,
          error: "",
        };
        fullCache.set(key, data);
        fullData = data;
        return;
      }
      let arr = content.split("\n");
      if (arr.length && arr[arr.length - 1] === "") arr.pop();
      let truncated = false;
      if (arr.length > MAX_LINES) {
        arr = arr.slice(0, MAX_LINES);
        truncated = true;
      }
      const data: FullFileData = {
        lines: arr,
        binary: false,
        deleted: false,
        truncated,
        error: "",
      };
      fullCache.set(key, data);
      fullData = data;
    } catch (e) {
      if (seq !== loadSeq) return;
      fullData = {
        lines: [],
        binary: false,
        deleted: false,
        truncated: false,
        error: String(e),
      };
    } finally {
      if (seq === loadSeq) fullLoading = false;
    }
  }

  $effect(() => {
    const file = currentFile;
    const currentMode = mode;
    const targetRepo = repoPath;
    expanded = null;
    anchorCursor = 0;
    if (bodyEl) bodyEl.scrollTop = 0;
    if (!file) return;
    if (currentMode === "full" && targetRepo) {
      void loadFullFile(file, targetRepo);
    } else {
      loadSeq++;
      fullLoading = false;
    }
  });
</script>

<svelte:window onkeydown={handleWindowKeydown} />

{#if currentFile}
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div
    class="dm-overlay"
    use:portal
    role="dialog"
    aria-modal="true"
    aria-label={currentFile.path}
    tabindex="-1"
    onclick={(e) => e.target === e.currentTarget && onClose()}
  >
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="dm-panel" onclick={(e) => e.stopPropagation()}>
      <div class="dm-header">
        <div class="dm-title">
          <span class="dm-path" title={currentFile.path}
            >{currentFile.path}</span
          >
          {#if revision}
            <span class="dm-rev">@ {revision.slice(0, 8)}</span>
          {/if}
          {#if currentFile.binary}
            <span class="dm-stat dm-stat-bin">二进制</span>
          {:else}
            <span class="dm-stats">
              <span class="dm-stat dm-stat-add">+{stats.added}</span>
              <span class="dm-stat dm-stat-del">-{stats.removed}</span>
            </span>
          {/if}
        </div>
        <div class="dm-actions">
          {#if repoPath}
            <div class="dm-tabs" role="tablist" aria-label="视图模式">
              <button
                type="button"
                class="dm-tab"
                class:active={mode === "diff"}
                role="tab"
                aria-selected={mode === "diff"}
                onclick={() => (mode = "diff")}>Diff</button
              >
              <button
                type="button"
                class="dm-tab"
                class:active={mode === "full"}
                role="tab"
                aria-selected={mode === "full"}
                onclick={() => (mode = "full")}>整文件</button
              >
            </div>
            {#if mode === "full" && marks.changeAnchors.length > 0}
              <button
                type="button"
                class="dm-btn"
                onclick={jumpNextChange}
                title="跳转到下一处改动">下一处改动 ↓</button
              >
            {/if}
          {/if}
          {#if files.length > 1}
            <div class="dm-nav">
              <button
                type="button"
                class="dm-nav-btn"
                disabled={currentIndex <= 0}
                onclick={goPrev}
                title="上一个文件 (←)"
                aria-label="上一个文件">‹</button
              >
              <span class="dm-nav-count"
                >{currentIndex + 1} / {files.length}</span
              >
              <button
                type="button"
                class="dm-nav-btn"
                disabled={currentIndex >= files.length - 1}
                onclick={goNext}
                title="下一个文件 (→)"
                aria-label="下一个文件">›</button
              >
            </div>
          {/if}
          {#if onFileHistory}
            <button
              type="button"
              class="dm-btn"
              onclick={() => {
                const fp = currentFile.path;
                onClose();
                onFileHistory?.(fp);
              }}
              title="查看文件历史">历史</button
            >
          {/if}
          {#if onBlame}
            <button
              type="button"
              class="dm-btn"
              onclick={() => {
                const fp = currentFile.path;
                onClose();
                onBlame?.(fp);
              }}
              title="查看 blame">blame</button
            >
          {/if}
          <button
            type="button"
            class="dm-close"
            onclick={onClose}
            aria-label="关闭"
            title="关闭 (Esc)">×</button
          >
        </div>
      </div>

      <div class="dm-body" bind:this={bodyEl}>
        {#if mode === "diff" || !repoPath}
          <div class="dm-diff-wrap">
            {@render renderDiff(currentFile)}
          </div>
        {:else if fullLoading}
          <p class="dm-muted">加载整文件…</p>
        {:else if fullData?.error}
          <div class="dm-error">{fullData.error}</div>
        {:else if fullData?.deleted}
          <p class="dm-muted">
            该文件在此提交中已删除，请切换「Diff」查看删除内容。
          </p>
        {:else if fullData?.binary}
          <p class="dm-muted">二进制文件，无法显示文本内容。</p>
        {:else if fullData && fullData.lines.length === 0}
          <p class="dm-muted">空文件。</p>
        {:else if fullData}
          {#if fullData.truncated}
            <div class="dm-notice">
              文件较大，仅显示前 {MAX_LINES} 行。完整内容请在命令行查看。
            </div>
          {/if}
          <div class="dm-code">
            {#if marks.deletedAt.has(0)}
              {@const key = "d0"}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <div
                class="dm-del-strip"
                data-anchor="0"
                role="button"
                tabindex="0"
                onclick={() => toggle(key)}
                onkeydown={(e) => onActivate(e, () => toggle(key))}
                title="此处删除了 {marks.deletedAt.get(0)!.length} 行，点击查看"
              >
                ▾ {marks.deletedAt.get(0)!.length} 行被删除
              </div>
              {#if expanded === key}
                <div class="dm-old">
                  {#each marks.deletedAt.get(0)! as ol}
                    <div class="dm-old-line">- {ol}</div>
                  {/each}
                </div>
              {/if}
            {/if}
            {#each fullData.lines as line, i}
              {@const n = i + 1}
              {@const mark = marks.lineMarks.get(n)}
              {@const rowKey = "m" + n}
              {@const clickable = mark?.kind === "modified"}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
              <div
                class="dm-row"
                class:added={mark?.kind === "added"}
                class:modified={mark?.kind === "modified"}
                class:clickable
                data-anchor={mark ? n : undefined}
                role={clickable ? "button" : undefined}
                tabindex={clickable ? 0 : undefined}
                onclick={clickable ? () => toggle(rowKey) : undefined}
                onkeydown={clickable
                  ? (e) => onActivate(e, () => toggle(rowKey))
                  : undefined}
                title={clickable ? "点击查看改动前内容" : undefined}
              >
                <span class="dm-gutter"></span>
                <span class="dm-num">{n}</span>
                <span class="dm-line">{line || " "}</span>
              </div>
              {#if clickable && expanded === rowKey && mark.old.length > 0}
                <div class="dm-old">
                  {#each mark.old as ol}
                    <div class="dm-old-line">- {ol}</div>
                  {/each}
                </div>
              {/if}
              {#if marks.deletedAt.has(n)}
                {@const key = "d" + n}
                <!-- svelte-ignore a11y_click_events_have_key_events -->
                <div
                  class="dm-del-strip"
                  data-anchor={n}
                  role="button"
                  tabindex="0"
                  onclick={() => toggle(key)}
                  onkeydown={(e) => onActivate(e, () => toggle(key))}
                  title="此处删除了 {marks.deletedAt.get(n)!
                    .length} 行，点击查看"
                >
                  ▾ {marks.deletedAt.get(n)!.length} 行被删除
                </div>
                {#if expanded === key}
                  <div class="dm-old">
                    {#each marks.deletedAt.get(n)! as ol}
                      <div class="dm-old-line">- {ol}</div>
                    {/each}
                  </div>
                {/if}
              {/if}
            {/each}
          </div>
        {/if}
      </div>
    </div>
  </div>
{/if}

<style>
  .dm-overlay {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.72);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1050;
  }
  .dm-panel {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    width: min(1200px, 94vw);
    max-width: 94vw;
    height: 86vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .dm-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
    flex-wrap: wrap;
    row-gap: 6px;
  }
  .dm-title {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    flex: 1;
  }
  .dm-path {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 13px;
    font-weight: 600;
    color: var(--text-primary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .dm-rev {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .dm-stats {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    flex-shrink: 0;
  }
  .dm-stat {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    font-weight: 600;
    flex-shrink: 0;
  }
  .dm-stat-add {
    color: var(--accent-neon);
  }
  .dm-stat-del {
    color: var(--color-error);
  }
  .dm-stat-bin {
    color: var(--text-muted);
  }
  .dm-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .dm-tabs {
    display: inline-flex;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    overflow: hidden;
  }
  .dm-tab {
    background: transparent;
    border: none;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 10px;
    transition:
      background 0.12s,
      color 0.12s;
  }
  .dm-tab + .dm-tab {
    border-left: 1px solid var(--border-default);
  }
  .dm-tab:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .dm-tab.active {
    background: rgba(var(--cyan-rgb), 0.18);
    color: var(--accent-cyan);
    font-weight: 600;
  }
  .dm-nav {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .dm-nav-btn {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 14px;
    line-height: 1;
    width: 24px;
    height: 24px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
  }
  .dm-nav-btn:hover:not(:disabled) {
    background: var(--bg-hover);
    border-color: var(--accent-cyan);
    color: var(--accent-cyan);
  }
  .dm-nav-btn:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .dm-nav-count {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    color: var(--text-muted);
    min-width: 44px;
    text-align: center;
  }
  .dm-btn {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 9px;
    white-space: nowrap;
  }
  .dm-btn:hover {
    background: var(--bg-hover);
    border-color: var(--accent-cyan);
    color: var(--accent-cyan);
  }
  .dm-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    font-size: 20px;
    cursor: pointer;
    padding: 0 4px;
    line-height: 1;
    margin-left: 2px;
  }
  .dm-close:hover {
    color: var(--text-primary);
  }
  .dm-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .dm-diff-wrap {
    min-height: 100%;
  }
  .dm-error {
    background: var(--danger-bg);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 10px 16px;
    color: var(--color-error);
    font-size: 12px;
    white-space: pre-wrap;
  }
  .dm-muted {
    color: var(--text-muted);
    font-size: 12px;
    padding: 18px 16px;
    margin: 0;
  }
  .dm-notice {
    background: rgba(var(--warn-rgb), 0.14);
    border-bottom: 1px solid rgba(var(--warn-rgb), 0.35);
    color: var(--accent-gold);
    font-size: 12px;
    padding: 6px 16px;
  }
  .dm-code {
    padding: 6px 0;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    line-height: 1.55;
    width: max-content;
    min-width: 100%;
  }
  .dm-row {
    display: flex;
    align-items: stretch;
    white-space: pre;
  }
  .dm-row.clickable {
    cursor: pointer;
  }
  .dm-gutter {
    width: 3px;
    flex-shrink: 0;
    background: transparent;
  }
  .dm-row.added .dm-gutter {
    background: var(--accent-neon);
  }
  .dm-row.modified .dm-gutter {
    background: var(--accent-cyan);
  }
  .dm-row.added {
    background: rgba(var(--neon-rgb), 0.08);
  }
  .dm-row.modified {
    background: rgba(var(--cyan-rgb), 0.08);
  }
  .dm-row.clickable:hover {
    background: rgba(var(--cyan-rgb), 0.16);
  }
  .dm-num {
    flex-shrink: 0;
    width: 52px;
    padding: 0 10px 0 8px;
    text-align: right;
    color: var(--text-muted);
    user-select: none;
  }
  .dm-line {
    flex: 1;
    color: var(--text-primary);
    padding-right: 16px;
  }
  .dm-del-strip {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: 55px;
    padding: 1px 8px;
    color: var(--text-muted);
    font-size: 11px;
    cursor: pointer;
    border-top: 1px dashed rgba(var(--error-rgb), 0.45);
  }
  .dm-del-strip:hover {
    color: var(--color-error);
  }
  .dm-old {
    background: rgba(var(--error-rgb), 0.09);
    border-left: 3px solid rgba(var(--error-rgb), 0.55);
    margin-left: 55px;
    padding: 2px 0;
  }
  .dm-old-line {
    color: #f79aa6;
    padding: 0 12px;
    white-space: pre;
  }
</style>

<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import DiffView from "./DiffView.svelte";

  interface LogEntry {
    sha: string;
    full_sha: string;
    message: string;
    author: string;
    date: string;
  }
  interface DiffLine {
    kind: "Context" | "Added" | "Removed";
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

  let {
    path,
    filePath,
    onClose,
  }: {
    path: string;
    filePath: string;
    onClose: () => void;
  } = $props();

  let commits: LogEntry[] = $state([]);
  let listEl: HTMLDivElement | undefined = $state();
  let selectedCommit: LogEntry | null = $state(null);
  let diff: FileDiff | null = $state(null);
  let loading = $state(true);
  let diffLoading = $state(false);
  let diffRequest = 0;
  let error = $state(""); // 列表加载错误
  let diffError = $state(""); // diff 加载错误(独立,避免污染左侧列表)

  function fmtDate(s: string): string {
    return s.replace(/(\d{2}:\d{2}):\d{2}.*/, "$1");
  }

  function scrollToCommit(sha: string) {
    const row = listEl?.querySelector<HTMLElement>(
      `[data-sha="${CSS.escape(sha)}"]`,
    );
    row?.scrollIntoView({ block: "nearest" });
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
      return;
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    const active = document.activeElement as HTMLElement | null;
    if (active) {
      const tag = active.tagName;
      if (
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        active.isContentEditable
      )
        return;
    }
    if (loading || error || commits.length === 0) return;
    const isDown = e.key === "ArrowDown" || e.key === "j" || e.key === "J";
    const isUp = e.key === "ArrowUp" || e.key === "k" || e.key === "K";
    if (!isDown && !isUp) return;
    e.preventDefault();
    const cur = selectedCommit
      ? commits.findIndex((c) => c.full_sha === selectedCommit?.full_sha)
      : -1;
    let next: number;
    if (cur < 0) next = isDown ? 0 : commits.length - 1;
    else
      next = Math.min(commits.length - 1, Math.max(0, cur + (isDown ? 1 : -1)));
    const commit = commits[next];
    if (!commit) return;
    if (selectedCommit?.full_sha !== commit.full_sha) selectCommit(commit);
    scrollToCommit(commit.full_sha);
  }

  onMount(() => {
    window.addEventListener("keydown", onKeydown);
    return () => window.removeEventListener("keydown", onKeydown);
  });

  onMount(async () => {
    try {
      commits = await invoke<LogEntry[]>("repo_file_history", {
        path,
        filePath,
        maxCount: 100,
      });
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  });

  async function selectCommit(commit: LogEntry) {
    const request = ++diffRequest;
    selectedCommit = commit;
    diffLoading = true;
    diff = null;
    diffError = "";
    try {
      const result = await invoke<FileDiff | null>("repo_commit_file_diff", {
        path,
        sha: commit.full_sha,
        filePath,
      });
      if (request === diffRequest) diff = result;
    } catch (e) {
      if (request === diffRequest) diffError = String(e);
    } finally {
      if (request === diffRequest) diffLoading = false;
    }
  }

  function onActivate(e: KeyboardEvent, fn: () => void) {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      fn();
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="overlay"
  role="dialog"
  aria-label="文件历史"
  tabindex="-1"
  onclick={(e) => {
    if (e.target === e.currentTarget) onClose();
  }}
>
  <div class="panel">
    <div class="header">
      <h2 title={filePath}>文件历史: {filePath}</h2>
      <button class="close-btn" onclick={onClose} aria-label="关闭">✕</button>
    </div>

    <div class="content">
      <div class="commits-list" bind:this={listEl}>
        {#if loading}
          <p class="placeholder">加载中…</p>
        {:else if error}
          <p class="error">{error}</p>
        {:else if commits.length === 0}
          <p class="placeholder">该文件无提交历史</p>
        {:else}
          {#each commits as commit (commit.full_sha)}
            <div
              class="commit-row"
              class:selected={selectedCommit?.full_sha === commit.full_sha}
              data-sha={commit.full_sha}
              role="button"
              tabindex="0"
              onclick={() => selectCommit(commit)}
              onkeydown={(e) => onActivate(e, () => selectCommit(commit))}
            >
              <span class="commit-sha">{commit.sha}</span>
              <span class="commit-message" title={commit.message}
                >{commit.message}</span
              >
              <span class="commit-author" title={commit.author}
                >{commit.author}</span
              >
              <span class="commit-date">{fmtDate(commit.date)}</span>
            </div>
          {/each}
        {/if}
      </div>

      <div class="diff-panel">
        {#if diffLoading}
          <p class="placeholder">加载 diff 中…</p>
        {:else if diffError}
          <p class="error">{diffError}</p>
        {:else if selectedCommit && diff === null}
          <p class="placeholder">该提交未改动此文件</p>
        {:else if diff}
          <DiffView files={[diff]} compact />
        {:else}
          <p class="placeholder">选择一个提交查看 diff</p>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
  .overlay {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.75);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .panel {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    width: 90vw;
    height: 85vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 16px;
    border-bottom: 1px solid var(--border-default);
    background: var(--bg-elevated);
  }
  .header h2 {
    margin: 0;
    font-size: 14px;
    font-weight: 600;
    color: var(--text-primary);
  }
  .close-btn {
    background: transparent;
    border: none;
    color: var(--text-secondary);
    font-size: 18px;
    cursor: pointer;
    padding: 4px 8px;
    line-height: 1;
    transition: color 0.15s;
  }
  .close-btn:hover {
    color: var(--text-primary);
  }

  .content {
    display: flex;
    flex: 1;
    overflow: hidden;
  }
  .commits-list {
    width: 40%;
    border-right: 1px solid var(--border-default);
    overflow-y: auto;
    padding: 8px;
  }
  .diff-panel {
    flex: 1;
    overflow-y: auto;
    padding: 16px;
  }

  .commit-row {
    display: grid;
    grid-template-columns: 70px 1fr 120px 100px;
    gap: 8px;
    padding: 8px;
    border-radius: 4px;
    font-size: 12px;
    cursor: pointer;
    transition: background 0.15s;
  }
  .commit-row:hover {
    background: var(--bg-elevated);
  }
  .commit-row.selected {
    background: rgba(var(--cyan-rgb), 0.12);
  }
  .commit-sha {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--text-muted);
  }
  .commit-message {
    color: var(--text-primary);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .commit-author {
    color: var(--text-secondary);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .commit-date {
    color: var(--text-muted);
    text-align: right;
  }

  .placeholder {
    color: var(--text-muted);
    font-size: 12px;
    padding: 12px;
  }
  .error {
    color: var(--color-error);
    font-size: 12px;
    padding: 12px;
  }
</style>

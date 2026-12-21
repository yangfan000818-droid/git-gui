<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { ask } from "@tauri-apps/plugin-dialog";

  interface LogEntry {
    sha: string;
    full_sha: string;
    message: string;
    author: string;
    date: string;
  }
  interface StashRef {
    label: string;
  }
  interface ConflictedData {
    files: string[];
    autostash: StashRef | null;
  }

  type ActionKind = "pick" | "reword" | "squash" | "fixup" | "drop";

  interface Row {
    full_sha: string;
    sha: string;
    subject: string;
    action: ActionKind;
    message: string; // reword/squash 用
  }
  interface CommitFile {
    path: string;
    binary: boolean;
  }

  let {
    path,
    fromSha,
    onClose,
    onConflict,
    onDone,
  }: {
    path: string;
    fromSha: string;
    onClose: () => void;
    onConflict: (data: ConflictedData) => void;
    onDone: () => void;
  } = $props();

  let rows = $state<Row[]>([]);
  let loading = $state(true);
  let busy = $state(false);
  let error = $state("");

  async function load() {
    loading = true;
    error = "";
    try {
      const plan = await invoke<LogEntry[]>("repo_rebase_plan", {
        path,
        fromSha,
      });
      rows = plan.map((e) => ({
        full_sha: e.full_sha,
        sha: e.sha,
        subject: e.message,
        action: "pick" as ActionKind,
        message: e.message,
      }));
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  function move(i: number, dir: -1 | 1) {
    const j = i + dir;
    if (j < 0 || j >= rows.length) return;
    const next = [...rows];
    [next[i], next[j]] = [next[j], next[i]];
    rows = next;
  }

  // ── 拖拽重排 ──
  let dragIndex = $state<number | null>(null);
  let dropTarget = $state<{ index: number; after: boolean } | null>(null);

  // 把 from 移到 targetIndex 前/后,返回移除后实际插入位置
  function dropInsertIndex(
    from: number,
    targetIndex: number,
    after: boolean,
  ): number {
    let insertAt = targetIndex + (after ? 1 : 0);
    if (from < insertAt) insertAt--;
    return insertAt;
  }

  function dropAfter(e: DragEvent, i: number): boolean {
    const el = e.currentTarget as HTMLElement | null;
    if (!el) return dropTarget?.index === i ? !!dropTarget.after : false;
    const rect = el.getBoundingClientRect();
    return e.clientY > rect.top + rect.height / 2;
  }

  function onDragStart(e: DragEvent, i: number) {
    if (!(e.target as Element | null)?.closest(".rb-handle")) return;
    if (busy) {
      e.preventDefault();
      return;
    }
    dragIndex = i;
    dropTarget = null;
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = "move";
      e.dataTransfer.setData("text/plain", rows[i]?.full_sha ?? "");
    }
  }

  function onDragOver(e: DragEvent, i: number) {
    if (busy || dragIndex === null) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = "move";
    const after = dropAfter(e, i);
    if (dropInsertIndex(dragIndex, i, after) === dragIndex) {
      if (dropTarget) dropTarget = null;
      return;
    }
    if (dropTarget?.index === i && dropTarget.after === after) return;
    dropTarget = { index: i, after };
  }

  function onDragLeave(e: DragEvent, i: number) {
    const cur = e.currentTarget as HTMLElement | null;
    if (cur && e.relatedTarget && cur.contains(e.relatedTarget as Node)) return;
    if (dropTarget?.index === i) dropTarget = null;
  }

  function onDrop(e: DragEvent, i: number) {
    e.preventDefault();
    if (busy || dragIndex === null) {
      dragIndex = null;
      dropTarget = null;
      return;
    }
    const after = dropAfter(e, i);
    const from = dragIndex;
    const insertAt = dropInsertIndex(from, i, after);
    if (insertAt !== from) {
      const next = [...rows];
      const [moved] = next.splice(from, 1);
      next.splice(insertAt, 0, moved);
      rows = next;
    }
    dragIndex = null;
    dropTarget = null;
  }

  function onDragEnd() {
    dragIndex = null;
    dropTarget = null;
  }

  // ── 提交详情预览(只读) ──
  let previewSha = $state<string | null>(null);
  let previewMessage = $state("");
  let previewFiles = $state<CommitFile[]>([]);
  let previewLoading = $state(false);
  let previewError = $state("");
  let previewRequest = 0;

  async function selectPreview(r: Row) {
    const request = ++previewRequest;
    previewSha = r.full_sha;
    previewLoading = true;
    previewError = "";
    previewMessage = "";
    previewFiles = [];
    try {
      const [msg, files] = await Promise.all([
        invoke<string>("repo_commit_message", { path, sha: r.full_sha }),
        invoke<CommitFile[]>("repo_commit_files", { path, sha: r.full_sha }),
      ]);
      if (request !== previewRequest) return;
      previewMessage = msg;
      previewFiles = files;
    } catch (e) {
      if (request === previewRequest) previewError = String(e);
    } finally {
      if (request === previewRequest) previewLoading = false;
    }
  }

  function closePreview() {
    previewRequest++;
    previewSha = null;
    previewMessage = "";
    previewFiles = [];
    previewLoading = false;
    previewError = "";
  }

  function onRowClick(e: MouseEvent, i: number) {
    if (busy) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("button, select, input, textarea, a, .rb-handle"))
      return;
    const r = rows[i];
    if (r) void selectPreview(r);
  }

  // ── 校验(与后端一致,但更早给反馈) ──
  let validation = $derived.by(() => {
    const kept = rows.filter((r) => r.action !== "drop");
    if (kept.length === 0) return "不能丢弃全部提交";
    if (kept[0].action === "fixup" || kept[0].action === "squash")
      return "第一个保留的提交不能是 squash/fixup(没有可折叠的上一个)";
    for (const r of rows)
      if ((r.action === "reword" || r.action === "squash") && !r.message.trim())
        return "reword/squash 的提交信息不能为空";
    return "";
  });

  // 摘要:保留 N、丢弃 M、折叠 K
  let summary = $derived.by(() => {
    const drop = rows.filter((r) => r.action === "drop").length;
    const fold = rows.filter(
      (r) => r.action === "squash" || r.action === "fixup",
    ).length;
    const keep = rows.length - drop - fold;
    return { keep, fold, drop };
  });

  function buildItems() {
    return rows.map((r) => {
      switch (r.action) {
        case "pick":
          return { sha: r.full_sha, action: "Pick" };
        case "fixup":
          return { sha: r.full_sha, action: "Fixup" };
        case "drop":
          return { sha: r.full_sha, action: "Drop" };
        case "reword":
          return { sha: r.full_sha, action: { Reword: r.message } };
        case "squash":
          return { sha: r.full_sha, action: { Squash: r.message } };
      }
    });
  }

  async function start() {
    if (validation || busy) return;
    if (
      !(await ask(
        `开始交互式变基：保留 ${summary.keep} 个提交、折叠 ${summary.fold} 个、丢弃 ${summary.drop} 个。\n此操作会改写提交历史，已推送的提交请谨慎。确定?`,
        { title: "交互式变基", kind: "warning" },
      ))
    )
      return;
    busy = true;
    error = "";
    try {
      const outcome = await invoke<unknown>("repo_rebase_interactive", {
        path,
        fromSha,
        items: buildItems(),
      });
      // Conflicted → 交回 HistoryView 的 ConflictView;其余视为完成。
      if (
        outcome &&
        typeof outcome === "object" &&
        "Conflicted" in (outcome as Record<string, unknown>)
      ) {
        onConflict((outcome as { Conflicted: ConflictedData }).Conflicted);
      } else {
        onDone();
      }
    } catch (e) {
      error = String(e);
      busy = false;
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === "Escape" && !busy) onClose();
  }

  $effect(() => {
    load();
  });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div
  class="rb-overlay"
  role="dialog"
  aria-modal="true"
  tabindex="-1"
  onclick={() => !busy && onClose()}
  onkeydown={handleKeydown}
>
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="rb-panel" onclick={(e) => e.stopPropagation()}>
    <div class="rb-header">
      <h3>交互式变基</h3>
      <button
        class="rb-close"
        onclick={onClose}
        disabled={busy}
        aria-label="关闭">×</button
      >
    </div>

    <p class="rb-hint">
      从上到下依次应用(顶部为较早的提交)。变基会改写提交历史 ——
      已推送的提交请谨慎。
    </p>

    {#if error}
      <pre class="rb-error">{error}</pre>
    {/if}

    {#if loading}
      <p class="rb-muted">加载中…</p>
    {:else if rows.length === 0}
      <p class="rb-muted">没有可变基的提交</p>
    {:else}
      <ul class="rb-list">
        {#each rows as r, i (r.full_sha)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <li
            class="rb-item"
            class:rb-drop={r.action === "drop"}
            class:rb-selected={previewSha === r.full_sha}
            class:rb-dragging={dragIndex === i}
            class:rb-drop-before={dropTarget?.index === i && !dropTarget?.after}
            class:rb-drop-after={dropTarget?.index === i && dropTarget?.after}
            onclick={(e) => onRowClick(e, i)}
            ondragstart={(e) => onDragStart(e, i)}
            ondragover={(e) => onDragOver(e, i)}
            ondragleave={(e) => onDragLeave(e, i)}
            ondrop={(e) => onDrop(e, i)}
            ondragend={onDragEnd}
          >
            <span
              class="rb-handle"
              draggable={!busy}
              title="拖拽重排"
              aria-hidden="true">⠿</span
            >
            <span class="rb-reorder">
              <button
                class="rb-mv"
                disabled={i === 0 || busy}
                onclick={() => move(i, -1)}
                aria-label="上移">↑</button
              >
              <button
                class="rb-mv"
                disabled={i === rows.length - 1 || busy}
                onclick={() => move(i, 1)}
                aria-label="下移">↓</button
              >
            </span>
            <select class="rb-action" bind:value={r.action} disabled={busy}>
              <option value="pick">保留 (pick)</option>
              <option value="reword">改写信息 (reword)</option>
              <option value="squash">合并到上一个 (squash)</option>
              <option value="fixup">合并·丢信息 (fixup)</option>
              <option value="drop">丢弃 (drop)</option>
            </select>
            <span class="rb-sha">{r.sha}</span>
            {#if r.action === "reword" || r.action === "squash"}
              <input
                class="rb-msg"
                type="text"
                bind:value={r.message}
                placeholder="新的提交信息"
                disabled={busy}
              />
            {:else}
              <span class="rb-subject" title={r.subject}>{r.subject}</span>
            {/if}
          </li>
        {/each}
      </ul>

      {#if previewSha}
        <div class="rb-preview">
          <div class="rb-preview-head">
            <span class="rb-preview-title">
              提交详情 <code>{previewSha.slice(0, 8)}</code>
            </span>
            <button
              class="rb-preview-close"
              onclick={closePreview}
              aria-label="关闭提交详情"
              title="关闭预览">×</button
            >
          </div>
          {#if previewLoading}
            <p class="rb-preview-muted">加载提交详情中…</p>
          {:else if previewError}
            <p class="rb-preview-error">{previewError}</p>
          {:else}
            <pre class="rb-preview-msg">{previewMessage}</pre>
            {#if previewFiles.length === 0}
              <p class="rb-preview-muted">无文件改动</p>
            {:else}
              <ul class="rb-preview-files">
                {#each previewFiles as f (f.path)}
                  <li class="rb-preview-file">
                    <span class="rb-preview-path" title={f.path}>{f.path}</span>
                    {#if f.binary}
                      <span class="rb-preview-bin">二进制</span>
                    {/if}
                  </li>
                {/each}
              </ul>
            {/if}
          {/if}
        </div>
      {/if}

      <div class="rb-summary">
        保留 {summary.keep} · 折叠 {summary.fold} · 丢弃 {summary.drop}
        {#if validation}<span class="rb-invalid">— {validation}</span>{/if}
      </div>

      <div class="rb-actions">
        <button
          class="rb-start"
          disabled={busy || !!validation}
          onclick={start}
          title="按上面的计划开始变基(git rebase -i)"
        >
          {busy ? "变基中…" : "开始变基"}
        </button>
        <button class="rb-cancel" disabled={busy} onclick={onClose}>取消</button
        >
      </div>
    {/if}
  </div>
</div>

<style>
  .rb-overlay {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.75);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .rb-panel {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    width: 640px;
    max-width: 94%;
    max-height: 86%;
    display: flex;
    flex-direction: column;
  }
  .rb-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 14px 18px 6px;
  }
  .rb-header h3 {
    font-size: 15px;
    font-weight: 600;
    color: var(--text-primary);
    margin: 0;
  }
  .rb-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    font-size: 18px;
    cursor: pointer;
    padding: 0 4px;
    line-height: 1;
  }
  .rb-close:hover:not(:disabled) {
    color: var(--text-primary);
  }
  .rb-close:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .rb-hint {
    color: var(--text-muted);
    font-size: 12px;
    margin: 0;
    padding: 0 18px 8px;
  }
  .rb-error {
    background: rgba(var(--error-rgb), 0.12);
    border-top: 1px solid rgba(var(--error-rgb), 0.25);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 8px 18px;
    color: var(--color-error);
    font-size: 12px;
    white-space: pre-wrap;
    margin: 0;
  }
  .rb-muted {
    color: var(--text-muted);
    font-size: 12px;
    text-align: center;
    padding: 22px 18px;
    margin: 0;
  }
  .rb-list {
    list-style: none;
    margin: 0;
    padding: 6px 12px;
    overflow-y: auto;
  }
  .rb-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    border-radius: 4px;
    position: relative;
  }
  .rb-item:hover {
    background: var(--bg-hover);
  }
  .rb-selected {
    background: rgba(var(--cyan-rgb), 0.12);
  }
  .rb-selected:hover {
    background: rgba(var(--cyan-rgb), 0.16);
  }
  .rb-dragging {
    opacity: 0.45;
  }
  .rb-drop-before::before,
  .rb-drop-after::after {
    content: "";
    position: absolute;
    left: 4px;
    right: 4px;
    height: 2px;
    border-radius: 1px;
    background: var(--accent-cyan);
    pointer-events: none;
  }
  .rb-drop-before::before {
    top: -1px;
  }
  .rb-drop-after::after {
    bottom: -1px;
  }
  .rb-handle {
    color: var(--text-muted);
    cursor: grab;
    font-size: 13px;
    line-height: 1;
    flex-shrink: 0;
    user-select: none;
  }
  .rb-handle:active {
    cursor: grabbing;
  }
  .rb-drop {
    opacity: 0.5;
  }
  .rb-reorder {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .rb-mv {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 3px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 9px;
    line-height: 1;
    padding: 1px 4px;
  }
  .rb-mv:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .rb-mv:disabled {
    opacity: 0.3;
    cursor: default;
  }
  .rb-action {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 4px 6px;
    flex-shrink: 0;
  }
  .rb-sha {
    color: var(--text-muted);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    flex-shrink: 0;
  }
  .rb-subject {
    color: var(--text-secondary);
    font-size: 13px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
    min-width: 0;
  }
  .rb-msg {
    flex: 1;
    min-width: 0;
    background: var(--bg-surface);
    border: 1px solid rgba(var(--neon-rgb), 0.15);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 4px 8px;
  }
  .rb-preview {
    border-top: 1px solid var(--border-default);
    background: var(--bg-surface);
    padding: 8px 18px 10px;
    max-height: 180px;
    overflow-y: auto;
    flex-shrink: 0;
  }
  .rb-preview-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .rb-preview-title {
    color: var(--text-secondary);
    font-size: 12px;
    font-weight: 600;
  }
  .rb-preview-title code {
    color: var(--text-muted);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-weight: 400;
  }
  .rb-preview-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    font-size: 15px;
    cursor: pointer;
    padding: 0 2px;
    line-height: 1;
  }
  .rb-preview-close:hover {
    color: var(--text-primary);
  }
  .rb-preview-muted {
    color: var(--text-muted);
    font-size: 12px;
    margin: 0;
    padding: 4px 0;
  }
  .rb-preview-error {
    color: var(--color-error);
    font-size: 12px;
    margin: 0;
    padding: 4px 0;
    white-space: pre-wrap;
  }
  .rb-preview-msg {
    color: var(--text-primary);
    font-size: 12px;
    line-height: 1.45;
    white-space: pre-wrap;
    word-break: break-word;
    margin: 0 0 6px;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  }
  .rb-preview-files {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .rb-preview-file {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    min-width: 0;
  }
  .rb-preview-path {
    color: var(--text-secondary);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .rb-preview-bin {
    color: var(--text-muted);
    font-size: 10px;
    flex-shrink: 0;
  }
  .rb-summary {
    color: var(--text-muted);
    font-size: 12px;
    padding: 8px 18px 0;
    border-top: 1px solid var(--border-default);
  }
  .rb-invalid {
    color: var(--accent-gold);
  }
  .rb-actions {
    display: flex;
    gap: 8px;
    padding: 12px 18px 16px;
  }
  .rb-start {
    background: rgba(var(--neon-rgb), 0.12);
    border: 1px solid rgba(var(--neon-rgb), 0.25);
    border-radius: 4px;
    color: #fff;
    cursor: pointer;
    font-size: 13px;
    padding: 6px 18px;
  }
  .rb-start:hover:not(:disabled) {
    background: rgba(var(--neon-rgb), 0.18);
  }
  .rb-start:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .rb-cancel {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 13px;
    padding: 6px 16px;
  }
  .rb-cancel:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .rb-cancel:disabled {
    opacity: 0.4;
    cursor: default;
  }
</style>

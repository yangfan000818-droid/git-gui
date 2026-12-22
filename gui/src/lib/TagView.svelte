<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { ask } from "@tauri-apps/plugin-dialog";

  interface TagInfo {
    name: string;
    oid: string;
    target: string;
    message: string;
  }

  let {
    path,
    onChanged,
    onClose,
  }: {
    path: string;
    onChanged: () => void;
    onClose: () => void;
  } = $props();

  let tags = $state<TagInfo[]>([]);
  let loading = $state(true);
  let busy = $state(false);
  let error = $state("");
  let newName = $state("");
  let newMessage = $state("");
  let pushed = $state(new Map<string, string>()); // 本次会话已推送的 tag(显示 ✓)

  async function load() {
    loading = true;
    error = "";
    try {
      tags = await invoke<TagInfo[]>("repo_tags", { path });
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  // 在 HEAD 创建 tag(message 非空 → 注释标签)。
  async function create() {
    const name = newName.trim();
    if (loading || busy || !name) return;
    busy = true;
    error = "";
    try {
      await invoke("repo_create_tag", {
        path,
        name,
        target: null,
        message: newMessage.trim() || null,
      });
      newName = "";
      newMessage = "";
      await load();
      onChanged();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function remove({ name, oid }: TagInfo) {
    if (busy) return;
    const target = path;
    busy = true;
    error = "";
    try {
      if (
        !(await ask(`确定删除 tag「${name}」?`, {
          title: "删除 Tag",
          kind: "warning",
        }))
      )
        return;
      await invoke("repo_delete_tag", { path: target, name, oid });
      pushed = new Map(pushed);
      pushed.delete(name);
      await load();
      onChanged();
    } catch (e) {
      await load();
      error = String(e);
    } finally {
      busy = false;
    }
  }

  // 推送该 tag 到默认远程。
  async function push({ name, oid }: TagInfo) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      await invoke("repo_push_tag", { path, name });
      pushed = new Map(pushed).set(name, oid);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  // 一键全推所有 tag。
  async function pushAll() {
    if (busy) return;
    busy = true;
    error = "";
    try {
      await invoke("repo_push_all_tags", { path });
      pushed = new Map(tags.map((t) => [t.name, t.oid]));
    } catch (e) {
      error = String(e);
    } finally {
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
  class="tv-overlay"
  role="dialog"
  aria-modal="true"
  tabindex="-1"
  onclick={() => !busy && onClose()}
  onkeydown={handleKeydown}
>
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="tv-panel" onclick={(e) => e.stopPropagation()}>
    <div class="tv-header">
      <h3>Tag 标签</h3>
      <button
        class="tv-close"
        disabled={busy}
        onclick={onClose}
        aria-label="关闭">×</button
      >
    </div>

    {#if error}
      <div class="tv-error">{error}</div>
    {/if}

    <!-- 在 HEAD 创建 -->
    <div class="tv-create">
      <input
        class="tv-input"
        type="text"
        bind:value={newName}
        placeholder="新 tag 名称"
        disabled={busy}
      />
      <input
        class="tv-input"
        type="text"
        bind:value={newMessage}
        placeholder="注释(可选,留空为轻量标签)"
        disabled={busy}
        onkeydown={(e) => e.key === "Enter" && create()}
      />
      <button
        class="tv-create-btn"
        disabled={loading || busy || !newName.trim()}
        onclick={create}
        title="在当前 HEAD 创建 tag(填注释则为注释标签)">创建</button
      >
    </div>

    {#if loading}
      <p class="tv-muted">加载中…</p>
    {:else if tags.length === 0}
      <p class="tv-muted">没有 tag</p>
    {:else}
      <div class="tv-pushall-bar">
        <button
          class="tv-pushall-btn"
          disabled={busy}
          onclick={pushAll}
          title="把全部本地 tag 推送到远程(git push --tags)"
        >
          推送全部 Tag
        </button>
      </div>
      <ul class="tv-list">
        {#each tags as t (t.name)}
          <li class="tv-item">
            <div class="tv-info">
              <span class="tv-name">{t.name}</span>
              <span class="tv-meta">
                <span class="tv-target">{t.target}</span>
                {#if t.message}<span class="tv-msg">{t.message}</span>{/if}
              </span>
            </div>
            <button
              class="tv-push"
              disabled={busy || pushed.get(t.name) === t.oid}
              onclick={() => push(t)}
              title="把该 tag 推送到远程(git push <remote> <tag>)"
              >{pushed.get(t.name) === t.oid ? "已推送 ✓" : "推送"}</button
            >
            <button
              class="tv-del"
              disabled={busy}
              onclick={() => remove(t)}
              title="删除此 tag(git tag -d)">删除</button
            >
          </li>
        {/each}
      </ul>
    {/if}
  </div>
</div>

<style>
  .tv-overlay {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.75);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .tv-panel {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 8px;
    width: 480px;
    max-width: 92%;
    max-height: 82%;
    overflow-y: auto;
  }
  .tv-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 14px 18px 10px;
  }
  .tv-header h3 {
    font-size: 15px;
    font-weight: 600;
    color: var(--text-primary);
    margin: 0;
  }
  .tv-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    font-size: 18px;
    cursor: pointer;
    padding: 0 4px;
    line-height: 1;
  }
  .tv-close:hover {
    color: var(--text-primary);
  }
  .tv-error {
    background: var(--danger-bg);
    border-top: 1px solid rgba(var(--error-rgb), 0.25);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 8px 18px;
    color: var(--color-error);
    font-size: 12px;
    white-space: pre-wrap;
  }
  .tv-muted {
    color: var(--text-muted);
    font-size: 12px;
    text-align: center;
    padding: 22px 18px;
    margin: 0;
  }
  .tv-create {
    display: flex;
    gap: 8px;
    padding: 8px 18px 12px;
    border-bottom: 1px solid var(--bg-hover);
  }
  .tv-input {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 6px 8px;
    min-width: 0;
  }
  .tv-input:first-of-type {
    flex: 0 0 130px;
  }
  .tv-input:nth-of-type(2) {
    flex: 1;
  }
  .tv-input:disabled {
    opacity: 0.5;
  }
  .tv-create-btn {
    background: rgba(var(--neon-rgb), 0.12);
    border: 1px solid rgba(var(--neon-rgb), 0.12);
    border-radius: 4px;
    color: #fff;
    cursor: pointer;
    font-size: 12px;
    padding: 6px 14px;
    white-space: nowrap;
    flex-shrink: 0;
  }
  .tv-create-btn:hover:not(:disabled) {
    background: #256a25;
  }
  .tv-create-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .tv-list {
    list-style: none;
    margin: 0;
    padding: 6px 0 12px;
  }
  .tv-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 18px;
  }
  .tv-item:hover {
    background: var(--bg-elevated);
  }
  .tv-info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .tv-name {
    font-size: 13px;
    color: var(--accent-gold);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tv-meta {
    display: flex;
    gap: 8px;
    min-width: 0;
    font-size: 11px;
  }
  .tv-target {
    color: var(--text-muted);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    flex-shrink: 0;
  }
  .tv-msg {
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tv-push {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 3px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 8px;
    flex-shrink: 0;
  }
  .tv-push:hover:not(:disabled) {
    background: #2a3a4a;
    border-color: #3a5a7a;
    color: #cfe2ff;
  }
  .tv-push:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .tv-del {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 3px;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 8px;
    flex-shrink: 0;
  }
  .tv-del:hover:not(:disabled) {
    background: #3a2020;
    border-color: #7a3a3a;
    color: #f88;
  }
  .tv-del:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .tv-pushall-bar {
    padding: 8px 18px 0;
    border-top: 1px solid var(--bg-hover);
  }
  .tv-pushall-btn {
    width: 100%;
    background: rgba(var(--cyan-rgb), 0.12);
    border: 1px solid rgba(var(--cyan-rgb), 0.2);
    border-radius: 4px;
    color: var(--accent-cyan);
    cursor: pointer;
    font-size: 12px;
    padding: 6px 14px;
  }
  .tv-pushall-btn:hover:not(:disabled) {
    background: rgba(var(--cyan-rgb), 0.18);
  }
  .tv-pushall-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
</style>

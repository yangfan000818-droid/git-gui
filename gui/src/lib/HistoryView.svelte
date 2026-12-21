<script module lang="ts">
  // ── 跨挂载快照缓存(key = 仓库路径) ──
  // 切 tab 会销毁重建组件,每次都全量重拉 log + 转圈。这里在销毁/切仓时把列表
  // 状态存进模块级 Map,重挂载命中后先渲染缓存(0 等待),再后台重验证。
  // 纯内存,随进程生命周期;接口引用实例脚本里的类型(编译合并为同一模块,可见)。
  interface HistorySnapshot {
    subLen: number; // 保存时的子仓数,不一致视为失效(单仓/多仓命令不同)
    commits: GraphCommit[];
    mergedRows: MergedLogEntry[];
    mergedGraph: MergedGraphCommit[];
    allRoots: RootMeta[];
    focusedRoots: number[] | null;
    maxCount: number;
    hasMore: boolean;
    branches: string[];
    selectedBranch: string;
    authorFilter: string;
    grepFilter: string;
    scrollTop: number;
  }
  const historyCache = new Map<string, HistorySnapshot>();
</script>

<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { ask, message } from "@tauri-apps/plugin-dialog";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { onMount, onDestroy, untrack } from "svelte";
  import type { RepoView } from "./gitTypes";
  import type { WorkspaceRoot } from "./workspace";
  import DiffView from "$lib/DiffView.svelte";
  import RebaseTodoView from "$lib/RebaseTodoView.svelte";
  import ReflogView from "$lib/ReflogView.svelte";
  import {
    beginSplitResize,
    clampSplitWidth,
    clearStoredWidth,
    readStoredWidth,
    storeWidth,
  } from "$lib/split";
  import {
    clampPopoverPosition,
    estimateRowWidth,
    formatRepoShortLabel,
    type CommitRef,
  } from "$lib/historyHelpers";

  // ── 类型（与 gitcore serde 对应） ──
  interface LogEntry {
    sha: string;
    full_sha: string;
    message: string;
    author: string;
    date: string;
  }
  interface GraphEdge {
    from_lane: number;
    to_lane: number;
  }
  interface GraphCommit {
    entry: LogEntry;
    lane: number;
    edges: GraphEdge[];
    refs?: CommitRef[];
    is_merge?: boolean;
  }
  // 合并视图(主仓 + 各子仓)中的一条提交,带仓库标识。
  interface MergedLogEntry {
    entry: LogEntry;
    repo_index: number;
    repo_label: string; // "" = 主仓,否则子仓相对路径
    repo_path: string; // 该提交所属仓库的绝对路径(操作定位用)
    refs?: CommitRef[];
    is_merge?: boolean;
  }
  // 多 root 合并拓扑图的一条提交(lane/edges 已全局偏移)。
  interface MergedGraphCommit {
    entry: LogEntry;
    lane: number;
    edges: GraphEdge[];
    edge_roots: number[]; // 与 edges 平行:每条 edge 所在车道的 root(repo_index)
    repo_index: number; // 0=主仓,1..N=子仓
    repo_label: string;
    repo_path: string;
    refs?: CommitRef[];
    is_merge?: boolean;
  }
  // 一个 root 的元信息(后端权威 repo_index + 标签/路径)。
  interface RootMeta {
    index: number;
    label: string;
    path: string;
  }
  interface MergedGraphLog {
    roots: RootMeta[];
    commits: MergedGraphCommit[];
    warnings: string[];
    anchor_repo_path: string | null;
    // 增量窗口拼接锚点:skip>0 时为第 skip-1 条(前端已持有的最后一条)的 full_sha。
    anchor: string | null;
  }
  interface GraphLog {
    commits: GraphCommit[];
    anchor: string | null;
  }
  interface MergedLog {
    entries: MergedLogEntry[];
    roots: RootMeta[];
    warnings: string[];
    anchor: string | null;
    anchor_repo_path?: string | null;
  }
  // 统一绘制视图模型:单仓 GraphCommit 与多仓 MergedGraphCommit 各自 map 成此扁平结构,
  // 虚拟滚动 / SVG 绘制全基于它(不强行 union,避免模板 TS 据 hasSub 收窄失败)。
  interface Drawable {
    entry: LogEntry;
    lane: number;
    edges: GraphEdge[];
    nodeColor: string;
    edgeColors: string[]; // 与 edges 平行,逐边颜色
    edgeRepoIndices: number[]; // 与 edges 平行,逐边所属 repo_index(悬停同仓高亮)
    repoPath: string;
    repoIndex: number;
    repoLabel: string;
    refs: CommitRef[];
    isMerge: boolean;
    focused: boolean; // 节点/行聚焦:false = 灰显(仍在位、可选中),单仓恒 true
    edgeFocused: boolean[]; // 与 edges 平行:每条边按其所在车道 root 的焦点(pass-through 边可能属别的仓)
  }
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
  interface StashRef {
    label: string;
  }
  // 分支下拉(仅取本地分支名,用于按分支筛选 log)
  interface BranchInfo {
    name: string;
    is_remote: boolean;
  }
  // smart checkout 结果(externally tagged)
  type SwitchOutcome = "Switched" | { StashConflict: { files: string[] } };
  interface ConflictedData {
    files: string[];
    autostash: StashRef | null;
  }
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
    | { FastForwarded: unknown }
    | { Integrated: unknown }
    | { Conflicted: ConflictedData }
    | { StashRestoreConflict: unknown }
    | { SubmoduleSyncFailed: unknown };

  function outcomeVariant(o: UpdateOutcome): OutcomeVariant {
    if (typeof o === "string") return o as OutcomeVariant;
    return Object.keys(o)[0] as OutcomeVariant;
  }
  function outcomeData<T>(o: UpdateOutcome): T | undefined {
    if (typeof o === "string") return undefined;
    return (o as unknown as Record<string, T>)[Object.keys(o)[0]];
  }

  // ── Props ──
  let {
    path,
    submodules = [],
    roots = [],
    activePath,
    onSelectRoot,
    onFileHistory,
    onUndoable,
  }: {
    path: string;
    submodules?: RepoView[];
    roots?: WorkspaceRoot[];
    activePath: string;
    onSelectRoot: (path: string) => void;
    onFileHistory?: (filePath: string, repoPath: string) => void;
    // 危险操作完成后上抛撤销凭据(由 +page 出带「撤销」按钮的 toast)。
    onUndoable?: (repoPath: string, message: string, action: unknown) => void;
  } = $props();

  // 有子仓 → 提交历史合并主仓 + 各子仓(线性 + 仓库标识);无子仓 → 沿用单仓拓扑图。
  let hasSub = $derived(roots.length > 0 || submodules.length > 0);
  let cacheKey = $derived(roots.length ? JSON.stringify([path, roots]) : path);

  // ── 状态 ──
  let commits = $state<GraphCommit[]>([]);
  let mergedRows = $state<MergedLogEntry[]>([]);
  // 当前分支下可用的仓库和子模块,按后端给出的 index 上色。
  let mergedGraph = $state<MergedGraphCommit[]>([]);
  let allRoots = $state<RootMeta[]>([]);
  let rootPicker: HTMLDetailsElement | undefined = $state();
  let rootWarnings = $state<string[]>([]);
  let rootOptions = $derived.by(() => {
    const modules = new Map(submodules.map((sub) => [sub.path, sub]));
    const depths = new Map<string, number>();
    return allRoots.map((root) => {
      const sub = modules.get(root.path);
      const parentDepth = sub?.parentPath
        ? depths.get(sub.parentPath)
        : undefined;
      // 筛选后父仓可能缺席,此时保留完整标签区分同名子模块。
      const depth = parentDepth === undefined ? 0 : parentDepth + 1;
      depths.set(root.path, depth);
      return {
        ...root,
        depth,
        name: depth && sub?.subRelPath ? sub.subRelPath : root.label,
      };
    });
  });
  // 聚焦集:null=全部聚焦(全亮);非空=仅这些 repo_index 聚焦,其余灰显(仍在位、可选中)。
  let focusedRoots = $state<number[] | null>(null);
  function isFocused(repoIndex: number): boolean {
    return focusedRoots === null || focusedRoots.includes(repoIndex);
  }
  function rootsChanged(next: RootMeta[]) {
    return (
      next.length !== allRoots.length ||
      next.some(
        (r, i) => r.path !== allRoots[i].path || r.index !== allRoots[i].index,
      )
    );
  }

  function applyRoots(result: MergedGraphLog | MergedLog) {
    if (rootsChanged(result.roots)) focusedRoots = null;
    allRoots = result.roots;
    rootWarnings = result.warnings;
  }

  function closeOutsidePicker(event: Event) {
    if (rootPicker?.open && !event.composedPath().includes(rootPicker)) {
      rootPicker.open = false;
    }
  }

  // 当前选中提交所属仓库的绝对路径(主仓或某子仓),详情与操作据此定位仓库。
  let selectedRepoPath = $state("");
  let loading = $state(false);
  let error = $state("");
  // maxCount = 已加载的总深度(全量重载按它拉);loadMore 每次增量取 PAGE 条。
  const PAGE = 50;
  let maxCount = $state(50);
  // 上次加载不足一页 → 历史到底,滚动不再触发 loadMore。
  let hasMore = $state(true);

  function fmtDate(s: string): string {
    // "2025-06-20 14:30:00 +0800" → "2025-06-20 14:30"
    return s.replace(/(\d{2}:\d{2}):\d{2}.*/, "$1");
  }
  let selectedCommit = $state<LogEntry | null>(null);
  let commitMsg = $state("");

  // ── 悬浮预览 / 右键菜单 / 视口尺寸 ──
  interface CommitTarget {
    entry: LogEntry;
    repoPath: string;
  }
  interface RowTarget extends CommitTarget {
    repoIndex: number;
    repoLabel: string;
    refs: CommitRef[];
    isMerge: boolean;
  }
  interface HoverState extends RowTarget {
    anchor: { left: number; top: number; right: number; bottom: number };
  }
  interface CtxMenuState extends RowTarget {
    x: number;
    y: number;
  }
  let hoverInfo = $state<HoverState | null>(null);
  let hoverTimer: number | undefined;
  let hoveredRepoIndex = $state<number | null>(null);
  let ctxMenu = $state<CtxMenuState | null>(null);
  let ctxMenuEl = $state<HTMLElement | null>(null);
  let windowW = $state(1024);
  let windowH = $state(768);
  let popoverW = $state(360);
  let popoverH = $state(200);
  let ctxW = $state(208);
  let ctxH = $state(360);
  let scrolledX = $state(false);
  let popoverPos = $derived(
    hoverInfo
      ? clampPopoverPosition(
          hoverInfo.anchor,
          { width: popoverW, height: popoverH },
          { width: windowW, height: windowH },
          8,
        )
      : { x: 0, y: 0 },
  );
  let ctxPos = $derived(
    ctxMenu
      ? clampPopoverPosition(
          {
            left: ctxMenu.x,
            top: ctxMenu.y,
            right: ctxMenu.x,
            bottom: ctxMenu.y,
          },
          { width: ctxW, height: ctxH },
          { width: windowW, height: windowH },
          0,
        )
      : { x: 0, y: 0 },
  );
  function syncViewport() {
    if (typeof window === "undefined") return;
    windowW = window.innerWidth;
    windowH = window.innerHeight;
  }
  function cancelHover() {
    if (hoverTimer !== undefined) {
      window.clearTimeout(hoverTimer);
      hoverTimer = undefined;
    }
    hoverInfo = null;
  }
  function closeContextMenu() {
    ctxMenu = null;
  }
  function scheduleHover(e: MouseEvent, target: RowTarget) {
    const row = e.currentTarget as HTMLElement | null;
    if (!row) return;
    cancelHover();
    hoverTimer = window.setTimeout(() => {
      hoverTimer = undefined;
      if (!row.isConnected) return;
      popoverW = 360;
      popoverH = 200;
      hoverInfo = { ...target, anchor: row.getBoundingClientRect() };
    }, 260);
  }
  function openCommitContext(e: MouseEvent, target: RowTarget) {
    e.preventDefault();
    cancelHover();
    ctxW = 208;
    ctxH = 360;
    ctxMenu = { ...target, x: e.clientX, y: e.clientY };
  }
  function refKindTitle(ref: CommitRef): string {
    switch (ref.kind) {
      case "Head":
        return `HEAD: ${ref.name}`;
      case "Local":
        return `本地分支: ${ref.name}`;
      case "Remote":
        return `远程分支: ${ref.name}`;
      case "Tag":
        return `标签: ${ref.name}`;
      default:
        return ref.name;
    }
  }
  function refKindClass(ref: CommitRef): string {
    return `ref-badge ref-${String(ref.kind).toLowerCase()}`;
  }
  let commitDiffs = $state<FileDiff[]>([]);
  // 子模块变更 → 该 old..new 区间的子仓提交(父仓 commit 展开子模块,对标 WebStorm)
  let submoduleRanges = $state<Record<string, LogEntry[]>>({});
  let detailLoading = $state(false);
  let detailRequest = 0;
  let detailError = $state("");
  let copied = $state(false);
  let authorFilter = $state("");
  let grepFilter = $state("");
  let filterTimeout: number | undefined;
  // 分支筛选:"" = 全部(当前 HEAD),否则按选中本地分支查 log。
  let branches = $state<string[]>([]);
  let selectedBranch = $state("");

  // ── 子模块变更检测 ──
  // 用 diff header 里的 gitlink mode 160000 判定(普通文件是 100644/100755/120000);
  // " 160000" 前导空格保证不会误配 blob SHA 子串(SHA 不含空格),比按 "Subproject commit"
  // 行内容判定更稳——避免普通文档文件含该行被误判为子模块。
  function isSubmoduleChange(f: FileDiff): boolean {
    return f.header_raw.includes(" 160000");
  }
  function subRange(f: FileDiff): { old: string; new: string } {
    let oldSha = "";
    let newSha = "";
    for (const h of f.hunks) {
      for (const l of h.lines) {
        const m = l.content.match(/^Subproject commit ([0-9a-f]+)/);
        if (!m) continue;
        if (l.kind === "Removed") oldSha = m[1];
        else if (l.kind === "Added") newSha = m[1];
      }
    }
    return { old: oldSha, new: newSha };
  }
  let submoduleDiffs = $derived(commitDiffs.filter(isSubmoduleChange));
  let normalDiffs = $derived(commitDiffs.filter((f) => !isSubmoduleChange(f)));

  // ── Cherry-pick / Revert 状态 ──
  let operationInProgress = $state(false);
  let operationError = $state("");
  // 重置到此:展开模式选择面板 + 选定模式
  let resetting = $state(false);
  let resetMode = $state<"Soft" | "Mixed" | "Hard">("Mixed");
  // 打 Tag:展开输入面板 + 名称/注释
  let tagging = $state(false);
  let tagName = $state("");
  let tagMessage = $state("");
  // 交互式变基:打开编辑器弹层(从 selectedCommit 起)
  let rebasing = $state(false);
  // reflog:打开 HEAD 历史弹层(查看/恢复)
  let showReflog = $state(false);

  // 独立冲突窗口解决/放弃后刷新历史(cherry-pick/revert/交互式变基的冲突走窗口)。
  let conflictDoneUnlisten: UnlistenFn | null = null;
  onMount(async () => {
    syncViewport();
    conflictDoneUnlisten = await listen("conflict-done", () => {
      void load();
    });
  });
  onDestroy(() => {
    clearTimeout(filterTimeout);
    cancelHover();
    closeContextMenu();
    hoveredRepoIndex = null;
    conflictDoneUnlisten?.();
    saveSnapshot(cacheKey, submodules.length);
  });

  // 把当前列表状态存入模块级缓存;空列表(加载失败/未完成)不缓存。
  function saveSnapshot(key: string, subLen: number) {
    if (!key) return;
    if (commits.length + mergedRows.length + mergedGraph.length === 0) return;
    historyCache.set(key, {
      subLen,
      commits,
      mergedRows,
      mergedGraph,
      allRoots,
      focusedRoots,
      maxCount,
      hasMore,
      branches,
      selectedBranch,
      authorFilter,
      grepFilter,
      scrollTop,
    });
  }

  // ── 数据加载 ──
  export function refreshHistory() {
    if (loading || operationInProgress) return;
    void loadBranches();
    void load(false);
  }

  let loadVersion = 0;
  async function load(resetScrollAfter = true) {
    const version = ++loadVersion;
    loading = true;
    error = "";
    try {
      if (graphMode) {
        const res = await invoke<MergedGraphLog>("repo_log_merged_topology", {
          path,
          roots: roots.length ? roots : null,
          maxCount,
          skip: 0,
          branch: selectedBranch || null,
          author: authorFilter || null,
          grep: grepFilter || null,
        });
        if (version !== loadVersion) return;
        mergedGraph = res.commits;
        applyRoots(res);
        hasMore = res.commits.length >= maxCount;
      } else if (hasSub) {
        const res = await invoke<MergedLog>("repo_log_merged", {
          path,
          roots: roots.length ? roots : null,
          maxCount,
          skip: 0,
          branch: selectedBranch || null,
          author: authorFilter || null,
          grep: grepFilter || null,
        });
        if (version !== loadVersion) return;
        mergedRows = res.entries;
        applyRoots(res);
        hasMore = res.entries.length >= maxCount;
      } else {
        const res = await invoke<GraphLog>("repo_log_topology", {
          path,
          maxCount,
          skip: 0,
          branch: selectedBranch || null,
          author: authorFilter || null,
          grep: grepFilter || null,
        });
        if (version !== loadVersion) return;
        commits = res.commits;
        rootWarnings = [];
        hasMore = res.commits.length >= maxCount;
      }
      // 重新筛选后只保留仍在当前列表中的提交，多仓可能共享同一个 SHA。
      if (selectedCommit) {
        const rows = hasSub ? (graphMode ? mergedGraph : mergedRows) : commits;
        const visible = rows.some(
          (row) =>
            row.entry.full_sha === selectedCommit?.full_sha &&
            ("repo_path" in row ? row.repo_path : path) === selectedRepoPath,
        );
        if (!visible) {
          selectedCommit = null;
          detailLoading = false;
        }
      }
    } catch (e) {
      if (version === loadVersion) error = String(e);
    } finally {
      if (version === loadVersion) {
        loading = false;
        if (resetScrollAfter) resetScroll();
      }
    }
  }

  // 拉本地分支名填充下拉(切到 history tab 会重新挂载,故无需跨组件实时同步)。
  async function loadBranches() {
    const paths = roots.length ? roots.map((root) => root.path) : [path];
    const names = new Set<string>();
    for (let i = 0; i < paths.length; i += 8) {
      const lists = await Promise.all(
        paths
          .slice(i, i + 8)
          .map((path) =>
            invoke<BranchInfo[]>("repo_branches", { path }).catch(() => []),
          ),
      );
      for (const branch of lists.flat()) {
        if (!branch.is_remote) names.add(branch.name);
      }
    }
    branches = [...names];
  }

  // 切换筛选分支:重置分页并立即重载(下拉是离散选择,无需 debounce)。
  function onBranchChange() {
    maxCount = 50;
    load();
  }

  // 列表总条数(供标题与空态判断,合并/单仓两种来源统一)。
  let rowCount = $derived(
    hasSub
      ? authorFilter === "" && grepFilter === ""
        ? mergedGraph.length
        : mergedRows.length
      : commits.length,
  );
  // 选中提交所属子仓的相对路径(主仓提交为空串),供详情头部标注操作目标仓库。
  let selectedRepoLabel = $derived(
    roots.length
      ? (roots.find((r) => r.path === selectedRepoPath)?.name ?? "")
      : selectedRepoPath && selectedRepoPath !== path
        ? selectedRepoPath.slice(path.length).replace(/^\/+/, "")
        : "",
  );

  function onCommitScroll(e: Event) {
    const el = e.target as HTMLElement;
    scrollTop = el.scrollTop;
    scrolledX = el.scrollLeft > 0;
    _viewportH = el.clientHeight;
    cancelHover();
    closeContextMenu();
    if (hoveredRepoIndex !== null) hoveredRepoIndex = null;
    if (el.scrollTop + el.clientHeight >= el.scrollHeight - 200) {
      void loadMore();
    }
  }

  // 滚动加载更多:增量拉取 [已加载, +PAGE) 窗口后追加,不全量重拉(lane 前缀确定,
  // 增量与已持有部分天然衔接)。用 anchor(后端算出的第 skip-1 条 sha)校验拼接点:
  // 失配说明两次请求间历史已变(新提交/rebase),退回全量重载当前深度。
  // 筛选态同样分页:多仓走线性 merged log,单仓走 topology(带 author/grep)。
  async function loadMore() {
    if (loading || !hasMore) return;
    const version = ++loadVersion;
    loading = true;
    try {
      if (graphMode) {
        const loaded = mergedGraph.length;
        if (loaded === 0) return;
        const res = await invoke<MergedGraphLog>("repo_log_merged_topology", {
          path,
          roots: roots.length ? roots : null,
          maxCount: PAGE,
          skip: loaded,
          branch: selectedBranch || null,
          author: null,
          grep: null,
        });
        if (version !== loadVersion) return;
        const last = mergedGraph[loaded - 1];
        if (
          res.anchor !== last.entry.full_sha ||
          res.anchor_repo_path !== last.repo_path ||
          rootsChanged(res.roots)
        ) {
          await load(false);
          return;
        }
        rootWarnings = res.warnings;
        mergedGraph = [...mergedGraph, ...res.commits];
        if (res.commits.length < PAGE) hasMore = false;
        maxCount = mergedGraph.length;
      } else if (hasSub) {
        // 多仓筛选态:线性时间线分页。
        const loaded = mergedRows.length;
        if (loaded === 0) return;
        const res = await invoke<MergedLog>("repo_log_merged", {
          path,
          roots: roots.length ? roots : null,
          maxCount: PAGE,
          skip: loaded,
          branch: selectedBranch || null,
          author: authorFilter || null,
          grep: grepFilter || null,
        });
        if (version !== loadVersion) return;
        const last = mergedRows[loaded - 1];
        const anchorRepoMismatch =
          res.anchor_repo_path !== undefined &&
          res.anchor_repo_path !== last.repo_path;
        if (
          res.anchor !== last.entry.full_sha ||
          anchorRepoMismatch ||
          rootsChanged(res.roots)
        ) {
          await load(false);
          return;
        }
        applyRoots(res);
        mergedRows = [...mergedRows, ...res.entries];
        if (res.entries.length < PAGE) hasMore = false;
        maxCount = mergedRows.length;
      } else {
        const loaded = commits.length;
        if (loaded === 0) return;
        const res = await invoke<GraphLog>("repo_log_topology", {
          path,
          maxCount: PAGE,
          skip: loaded,
          branch: selectedBranch || null,
          author: authorFilter || null,
          grep: grepFilter || null,
        });
        if (version !== loadVersion) return;
        if (res.anchor !== commits[loaded - 1].entry.full_sha) {
          await load(false);
          return;
        }
        commits = [...commits, ...res.commits];
        if (res.commits.length < PAGE) hasMore = false;
        maxCount = commits.length;
      }
    } catch (e) {
      if (version === loadVersion) error = String(e);
    } finally {
      if (version === loadVersion) loading = false;
    }
  }

  // repoPath:该提交所属仓库的绝对路径(合并视图下可能是子仓);单仓视图传主仓 path。
  async function selectCommit(entry: LogEntry, repoPath: string) {
    if (operationInProgress) return;
    const request = ++detailRequest;
    if (roots.length) onSelectRoot(repoPath);
    selectedCommit = entry;
    selectedRepoPath = repoPath;
    const stillSelected = () =>
      request === detailRequest &&
      selectedRepoPath === repoPath &&
      selectedCommit?.full_sha === entry.full_sha;
    detailLoading = true;
    detailError = "";
    operationError = "";
    commitMsg = "";
    commitDiffs = [];
    submoduleRanges = {};
    copied = false;
    resetting = false;
    tagging = false;
    try {
      const [msg, diffs] = await Promise.all([
        invoke<string>("repo_commit_message", {
          path: repoPath,
          sha: entry.full_sha,
        }),
        invoke<FileDiff[]>("repo_commit_files", {
          path: repoPath,
          sha: entry.full_sha,
        }),
      ]);
      if (!stillSelected()) return;
      commitMsg = msg;
      commitDiffs = diffs;
      void loadSubmoduleRanges(repoPath, diffs, stillSelected);
    } catch (e) {
      if (stillSelected()) detailError = String(e);
    } finally {
      if (stillSelected()) detailLoading = false;
    }
  }

  function clearCommitSelection() {
    if (operationInProgress) return;
    detailRequest++;
    selectedCommit = null;
    detailLoading = false;
    detailError = "";
    operationError = "";
    commitMsg = "";
    commitDiffs = [];
    submoduleRanges = {};
    copied = false;
    resetting = false;
    tagging = false;
    rebasing = false;
  }

  // 对该提交里的每个子模块指针变化,取其 old..new 区间的子仓提交(失败则只显示指针)。
  async function loadSubmoduleRanges(
    repoPath: string,
    diffs: FileDiff[],
    stillSelected: () => boolean,
  ) {
    for (const f of diffs) {
      if (!isSubmoduleChange(f)) continue;
      const { old, new: newSha } = subRange(f);
      if (!old || !newSha) continue; // 仅指针变更(modify)才有区间
      try {
        const commits = await invoke<LogEntry[]>("repo_submodule_commits", {
          path: repoPath,
          subPath: f.path,
          oldSha: old,
          newSha,
        });
        if (!stillSelected()) return; // 已切换,丢弃
        submoduleRanges = { ...submoduleRanges, [f.path]: commits };
      } catch {
        // 子仓未拉取该区间或为回退:存空数组,表示"已尝试但无结果"(区别于尚在加载)
        if (!stillSelected()) return;
        submoduleRanges = { ...submoduleRanges, [f.path]: [] };
      }
    }
  }

  async function copySha() {
    if (!selectedCommit) return;
    try {
      await navigator.clipboard.writeText(selectedCommit.full_sha);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch {
      // 某些环境 clipboard API 不可用,静默失败
    }
  }

  // 键盘激活
  function onActivate(e: KeyboardEvent, fn: () => void) {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      fn();
    }
  }

  // ── Cherry-pick / Revert 操作(支持指定提交/仓库,供详情工具栏与右键菜单复用) ──
  async function performOperation(
    command: "repo_cherry_pick" | "repo_revert",
    target: CommitTarget,
  ) {
    if (operationInProgress) return;
    const targetPath = target.repoPath;
    operationInProgress = true;
    operationError = "";
    try {
      const outcome = await invoke<UpdateOutcome>(command, {
        path: targetPath,
        sha: target.entry.full_sha,
      });
      if (outcomeVariant(outcome) === "Conflicted") {
        // 交独立冲突窗口解决;解决/放弃后经 conflict-done 事件刷新历史。
        await invoke("open_conflict_window", { path: targetPath });
      } else {
        await load();
      }
    } catch (e) {
      operationError = String(e);
    } finally {
      operationInProgress = false;
    }
  }

  function doOperation(command: "repo_cherry_pick" | "repo_revert") {
    if (!selectedCommit) return;
    void performOperation(command, {
      entry: selectedCommit,
      repoPath: selectedRepoPath,
    });
  }

  // ── 检出指定提交(进入 detached HEAD) ──
  async function checkoutCommit(target: CommitTarget) {
    if (operationInProgress) return;
    const targetPath = target.repoPath;
    const { entry } = target;
    const sha = entry.full_sha;
    operationInProgress = true;
    operationError = "";
    try {
      if (
        !(await ask(
          `检出 ${entry.sha} 将进入 detached HEAD（游离头指针，不在任何分支上）。确定?`,
          { title: "检出提交", kind: "warning" },
        ))
      )
        return;
      await invoke("repo_checkout_commit", {
        path: targetPath,
        sha,
      });
      await load();
    } catch (e) {
      const msg = String(e);
      // 工作区脏被拒 → 提供 smart checkout(对标 WebStorm:检出被挡时才提示)
      if (
        msg.includes("未提交改动") &&
        (await ask(
          `工作区有未提交改动。暂存后检出 ${sha.slice(0, 7)}(smart checkout)?\n改动会在检出后自动贴回。`,
          { title: "Smart Checkout" },
        ))
      ) {
        await smartCheckoutCommit(targetPath, sha);
        return;
      }
      operationError = msg;
    } finally {
      operationInProgress = false;
    }
  }

  function doCheckout() {
    if (!selectedCommit) return;
    void checkoutCommit({
      entry: selectedCommit,
      repoPath: selectedRepoPath,
    });
  }

  // 右键菜单动作:若当前选中尚未切换到目标行,先同步选中态再执行。
  function syncSelection(target: CommitTarget): boolean {
    if (operationInProgress) return false;
    if (
      !selectedCommit ||
      selectedCommit.full_sha !== target.entry.full_sha ||
      selectedRepoPath !== target.repoPath
    ) {
      void selectCommit(target.entry, target.repoPath);
    }
    return true;
  }
  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // clipboard API 不可用时静默失败
    }
  }
  function ctxViewDetail() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    syncSelection(target);
  }
  function ctxCopySha(short: boolean) {
    const target = ctxMenu;
    closeContextMenu();
    if (!target) return;
    void copyText(short ? target.entry.sha : target.entry.full_sha);
  }
  function ctxCherryPick() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    void performOperation("repo_cherry_pick", target);
  }
  function ctxRevert() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    void performOperation("repo_revert", target);
  }
  function ctxCheckout() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    void checkoutCommit(target);
  }
  function ctxReset() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    resetting = true;
    tagging = false;
  }
  function ctxTag() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    tagging = true;
    resetting = false;
  }
  function ctxRebase() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target || operationInProgress) return;
    if (!syncSelection(target)) return;
    rebasing = true;
  }
  function ctxFocusRepo() {
    const target = ctxMenu;
    closeContextMenu();
    if (!target) return;
    const root =
      allRoots.find((r) => r.path === target.repoPath) ??
      allRoots.find((r) => r.index === target.repoIndex);
    if (root) focusedRoots = [root.index];
  }
  function closeOutsideInteractive(event: Event) {
    closeOutsidePicker(event);
    if (ctxMenu && (!ctxMenuEl || !event.composedPath().includes(ctxMenuEl))) {
      ctxMenu = null;
    }
  }
  function isEditableTarget(target: EventTarget | null): boolean {
    const el = target as HTMLElement | null;
    if (!el || typeof el.tagName !== "string") return false;
    const tag = el.tagName;
    return (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      el.isContentEditable
    );
  }
  function navigationRows(): CommitTarget[] {
    if (hasSub && filtering) {
      return mergedRows.map((row) => ({
        entry: row.entry,
        repoPath: row.repo_path,
      }));
    }
    return drawables.map((d) => ({ entry: d.entry, repoPath: d.repoPath }));
  }
  function scrollRowIntoView(index: number) {
    const el = scrollEl;
    if (!el) return;
    const top = index * ROW_H;
    if (top < el.scrollTop) {
      el.scrollTop = top;
    } else if (top + ROW_H > el.scrollTop + el.clientHeight) {
      el.scrollTop = top + ROW_H - el.clientHeight;
    }
  }
  function hasOpenModal(): boolean {
    return (
      typeof document !== "undefined" &&
      document.querySelector('[role="dialog"], .update-overlay') !== null
    );
  }
  function onWindowKeydown(e: KeyboardEvent) {
    if (e.defaultPrevented || hasOpenModal()) return;
    if (e.key === "Escape") {
      if (ctxMenu) {
        closeContextMenu();
        return;
      }
      if (rootPicker?.open) {
        rootPicker.open = false;
        rootPicker.querySelector("summary")?.focus();
        return;
      }
      if (showReflog || rebasing) return;
      if (selectedCommit) clearCommitSelection();
      return;
    }
    const navDown = e.key === "ArrowDown" || e.key === "j";
    const navUp = e.key === "ArrowUp" || e.key === "k";
    if (!navDown && !navUp) return;
    if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
    if (isEditableTarget(e.target)) return;
    if (showReflog || rebasing || operationInProgress) return;
    const rows = navigationRows();
    if (rows.length === 0) return;
    e.preventDefault();
    if (ctxMenu) closeContextMenu();
    const current = selectedCommit
      ? rows.findIndex(
          (row) =>
            row.entry.full_sha === selectedCommit?.full_sha &&
            row.repoPath === selectedRepoPath,
        )
      : -1;
    const next = navDown
      ? current < 0
        ? 0
        : Math.min(rows.length - 1, current + 1)
      : current < 0
        ? rows.length - 1
        : Math.max(0, current - 1);
    const target = rows[next];
    if (!target) return;
    scrollRowIntoView(next);
    cancelHover();
    void selectCommit(target.entry, target.repoPath);
  }
  function onWindowResize() {
    syncViewport();
    cancelHover();
    closeContextMenu();
  }
  function scrollToTop() {
    if (scrollEl) scrollEl.scrollTop = 0;
    scrollTop = 0;
  }

  // smart checkout 提交:自动 stash → checkout → 贴回;贴回冲突时提示去改动列表解决。
  async function smartCheckoutCommit(targetPath: string, sha: string) {
    operationInProgress = true;
    operationError = "";
    try {
      const r = await invoke<SwitchOutcome>("repo_checkout_commit_autostash", {
        path: targetPath,
        sha,
      });
      if (typeof r === "object" && "StashConflict" in r) {
        await message(
          `已暂存改动并检出 ${sha.slice(0, 7)},但贴回时有冲突。\n请在改动列表中解决冲突;原改动仍保留在 stash 中。`,
          { title: "贴回有冲突", kind: "warning" },
        );
      }
      await load();
    } catch (e) {
      operationError = String(e);
    } finally {
      operationInProgress = false;
    }
  }

  // ── 重置到此(Reset Current Branch to Here) ──
  async function doReset() {
    if (!selectedCommit || operationInProgress) return;
    const targetPath = selectedRepoPath;
    const target = selectedCommit;
    const mode = resetMode;
    // 硬重置会丢弃工作区改动,额外二次确认。
    operationInProgress = true;
    operationError = "";
    try {
      if (
        mode === "Hard" &&
        !(await ask(
          `硬重置到 ${selectedCommit.sha}：将丢弃工作区与暂存区的所有未提交改动(不可恢复);分支位置可在完成后短暂撤销或经 reflog 找回。确定?`,
          { title: "硬重置", kind: "warning" },
        ))
      ) {
        return;
      }
      const undo = await invoke("repo_reset", {
        path: targetPath,
        sha: target.full_sha,
        mode,
      });
      resetting = false;
      await load();
      onUndoable?.(targetPath, `已重置到 ${target.sha}`, undo);
    } catch (e) {
      operationError = String(e);
    } finally {
      operationInProgress = false;
    }
  }

  // ── 在该提交打 Tag ──
  async function doTag() {
    if (!selectedCommit || operationInProgress) return;
    const name = tagName.trim();
    if (!name) return;
    operationInProgress = true;
    operationError = "";
    try {
      await invoke("repo_create_tag", {
        path: selectedRepoPath,
        name,
        target: selectedCommit.full_sha,
        message: tagMessage.trim() || null,
      });
      tagging = false;
      tagName = "";
      tagMessage = "";
      await load(false);
    } catch (e) {
      operationError = String(e);
    } finally {
      operationInProgress = false;
    }
  }

  // 赛博透明主题：跟随 body[data-theme] 切换 SVG 分支图霓虹色板。
  let isTransparent = $state(false);
  onMount(() => {
    const syncTheme = () => {
      isTransparent = document.body.dataset.theme === "transparent";
    };
    syncTheme();
    const observer = new MutationObserver(syncTheme);
    observer.observe(document.body, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
    return () => observer.disconnect();
  });

  // ── 可拖拽分栏宽度（提交列表 / 详情）──
  const HISTORY_SPLIT_KEY = "gitsail.split.history.width";
  const HISTORY_SPLIT_MIN = 220;
  const HISTORY_SPLIT_MAX = 720;
  let commitListWidth = $state<number | null>(
    readStoredWidth(HISTORY_SPLIT_KEY, HISTORY_SPLIT_MIN, HISTORY_SPLIT_MAX),
  );
  function historySplitMax(el: HTMLElement): number {
    return Math.max(
      HISTORY_SPLIT_MIN + 60,
      Math.min(HISTORY_SPLIT_MAX, el.clientWidth - 280),
    );
  }
  function startHistoryResize(e: PointerEvent) {
    const handle = e.currentTarget as HTMLElement;
    const split = handle.parentElement;
    const list = split?.querySelector<HTMLElement>(".commit-list");
    if (!split || !list) return;
    beginSplitResize({
      event: e,
      startWidth: list.getBoundingClientRect().width,
      min: HISTORY_SPLIT_MIN,
      max: () => historySplitMax(split),
      onResize: (w) => (commitListWidth = w),
      onEnd: (w) => {
        commitListWidth = w;
        storeWidth(HISTORY_SPLIT_KEY, w);
      },
    });
  }
  function resetHistoryWidth() {
    commitListWidth = null;
    clearStoredWidth(HISTORY_SPLIT_KEY);
  }
  function nudgeHistoryWidth(delta: number) {
    const handle = document.querySelector<HTMLElement>(
      ".split-handle[data-split='history']",
    );
    const split = handle?.parentElement;
    const list = split?.querySelector<HTMLElement>(".commit-list");
    if (!split || !list) return;
    const base = commitListWidth ?? list.getBoundingClientRect().width;
    const next = clampSplitWidth(
      base + delta,
      HISTORY_SPLIT_MIN,
      historySplitMax(split),
    );
    commitListWidth = next;
    storeWidth(HISTORY_SPLIT_KEY, next);
  }

  // ── SVG 图常量 ──
  const ROW_H = 44; // 单仓/合并统一行高(两行布局)
  const LANE_W = 10;
  const NODE_R = 3.25;
  const STRIPE_PAD = 4; // 多仓图态最左留白,给 root stripe(2px) 与车道拉开间距

  const LANE_COLORS = [
    "#56D364", // soft green
    "#58A6FF", // soft blue
    "#BC8CFF", // soft purple
    "#E3B341", // soft amber
    "#F7788B", // soft red
    "#F0883E", // soft orange
    "#79C0FF", // light blue
    "#FFA198", // salmon
    "#A5D6FF", // pale blue
    "#7EE787", // pale green
  ];

  // 赛博透明主题的霓虹蓝粉色板（电青 / 品红 / 酸绿 / 琥珀 / 全息紫）。
  const CYBER_LANE_COLORS = [
    "#00F0FF",
    "#FF2A85",
    "#00FF9F",
    "#FCEE0A",
    "#B026FF",
    "#4D7CFF",
    "#FF6EC7",
    "#5CF2FF",
    "#C8FF00",
    "#FF9F43",
  ];

  function laneColor(lane: number): string {
    const palette = isTransparent ? CYBER_LANE_COLORS : LANE_COLORS;
    return palette[lane % palette.length];
  }

  // 多仓图态整体右移 STRIPE_PAD,给最左 root stripe 留白(单仓 graphMode=false 不偏移)。
  function laneX(lane: number): number {
    return (graphMode ? STRIPE_PAD : 0) + lane * LANE_W + LANE_W / 2;
  }

  // ── 上色:单仓按 lane、多仓按 root ──
  function rootColor(i: number): string {
    const palette = isTransparent ? CYBER_LANE_COLORS : LANE_COLORS;
    return palette[i % palette.length];
  }
  // 多仓图态:有子仓且非筛选(筛选退化为线性 chip 列表);等价 hasSub && !filtering。
  let graphMode = $derived(hasSub && authorFilter === "" && grepFilter === "");

  // 统一绘制视图模型:单仓 / 多仓各自 map 成 Drawable,虚拟滚动与 SVG 全基于它。
  let drawables = $derived<Drawable[]>(
    graphMode
      ? mergedGraph.map((c) => ({
          entry: c.entry,
          lane: c.lane,
          edges: c.edges,
          nodeColor: rootColor(c.repo_index),
          edgeColors: c.edge_roots.map((ri) => rootColor(ri)),
          edgeRepoIndices: c.edge_roots,
          repoPath: c.repo_path,
          repoIndex: c.repo_index,
          repoLabel: c.repo_label,
          refs: c.refs ?? [],
          isMerge: c.is_merge ?? false,
          focused: isFocused(c.repo_index),
          edgeFocused: c.edge_roots.map((ri) => isFocused(ri)),
        }))
      : commits.map((c) => ({
          entry: c.entry,
          lane: c.lane,
          edges: c.edges,
          nodeColor: laneColor(c.lane),
          edgeColors: c.edges.map((e) => laneColor(e.from_lane)),
          edgeRepoIndices: c.edges.map(() => 0),
          repoPath: path,
          repoIndex: 0,
          repoLabel: "",
          refs: c.refs ?? [],
          isMerge: c.is_merge ?? false,
          focused: true,
          edgeFocused: c.edges.map(() => true),
        })),
  );

  function stripeOpacity(d: Drawable): number {
    if (!d.focused) return 0.12;
    if (
      graphMode &&
      hoveredRepoIndex !== null &&
      d.repoIndex !== hoveredRepoIndex
    ) {
      return 0.22;
    }
    return 0.5;
  }
  function edgeOpacity(d: Drawable, ei: number): number {
    if (!d.edgeFocused[ei]) return 0.18;
    if (
      graphMode &&
      hoveredRepoIndex !== null &&
      d.edgeRepoIndices[ei] !== hoveredRepoIndex
    ) {
      return 0.32;
    }
    return 1;
  }
  function nodeOpacity(d: Drawable): number {
    if (!d.focused) return 0.22;
    if (
      graphMode &&
      hoveredRepoIndex !== null &&
      d.repoIndex !== hoveredRepoIndex
    ) {
      return 0.4;
    }
    return 1;
  }

  // ── 派生:最大 lane 号 + SVG 尺寸 ──
  let maxLane = $derived(
    drawables.reduce((m, d) => {
      m = Math.max(m, d.lane);
      for (const e of d.edges) {
        m = Math.max(m, e.from_lane, e.to_lane);
      }
      return m;
    }, 0),
  );
  let svgWidth = $derived(
    (graphMode ? STRIPE_PAD : 0) + (maxLane + 1) * LANE_W,
  );
  let svgHeight = $derived(drawables.length * ROW_H);

  // ── 虚拟滚动:固定行高,只渲染可视区 ± 缓冲行,避免大历史下 DOM 爆炸 ──
  let scrollEl = $state<HTMLElement | null>(null);
  let scrollTop = $state(0);
  let _viewportH = $state(600);
  const VBUFFER = 8;
  // viewportH 不能低于一个屏幕高度,防止 bind:clientHeight 尚未更新(如切换仓库重建 DOM
  // 时 clientHeight 短暂为 0)导致 visibleRows 为空。
  let viewportH = $derived(Math.max(_viewportH, 200));

  // 图态可视窗口:gi 为全局行索引,SVG 与行均按 gi*ROW_H 定位以保持对齐。
  let visStart = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - VBUFFER));
  let visEnd = $derived(
    Math.min(
      drawables.length,
      Math.ceil((scrollTop + viewportH) / ROW_H) + VBUFFER,
    ),
  );
  let visibleRows = $derived(
    drawables.slice(visStart, visEnd).map((d, k) => ({ d, gi: visStart + k })),
  );

  // 合并视图可视窗口。
  let mergedHeight = $derived(mergedRows.length * ROW_H);
  let mStart = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - VBUFFER));
  let mEnd = $derived(
    Math.min(
      mergedRows.length,
      Math.ceil((scrollTop + viewportH) / ROW_H) + VBUFFER,
    ),
  );
  let visibleMerged = $derived(
    mergedRows.slice(mStart, mEnd).map((r, k) => ({ row: r, gi: mStart + k })),
  );

  // 信息列最小宽度:按已加载行估算最大单行需求(保底 240px),让长消息可真实横滚。
  let contentMinWidth = $derived.by(() => {
    let max = 240;
    if (hasSub && filtering) {
      for (const row of mergedRows) {
        max = Math.max(
          max,
          estimateRowWidth(row.entry, row.refs ?? [], row.repo_label),
        );
      }
    } else {
      for (const d of drawables) {
        max = Math.max(
          max,
          estimateRowWidth(
            d.entry,
            d.refs,
            graphMode ? formatRepoShortLabel(d.repoLabel, d.repoPath) : "",
          ),
        );
      }
    }
    return Math.ceil(max);
  });

  // 重置滚动到顶(筛选变化 / 切换仓库时,避免 scrollTop 停留在旧列表的越界位置)。
  function resetScroll() {
    scrollTop = 0;
    scrolledX = false;
    if (scrollEl) {
      scrollEl.scrollTop = 0;
      scrollEl.scrollLeft = 0;
    }
  }
  // 筛选激活时,过滤后的子集 parent 链断裂会让 topology lane 爆炸(图无意义且会撑爆布局挤掉提交列),
  // 故筛选态下不画拓扑图,退化为线性提交列表。
  let filtering = $derived(authorFilter !== "" || grepFilter !== "");

  // ── Edge → SVG path d ──
  function edgePath(edge: GraphEdge, rowIndex: number): string {
    const x1 = laneX(edge.from_lane);
    const x2 = laneX(edge.to_lane);
    const y1 = rowIndex * ROW_H + ROW_H / 2;
    const y2 = (rowIndex + 1) * ROW_H + ROW_H / 2;

    if (edge.from_lane === edge.to_lane) {
      return `M ${x1} ${y1} L ${x1} ${y2}`;
    }
    // 平滑贝塞尔 S 曲线:水平差越大,控制点偏移越多
    const dx = Math.abs(x2 - x1);
    const dy = Math.min(ROW_H * 0.65, Math.max(dx * 0.5, ROW_H * 0.35));
    return `M ${x1} ${y1} C ${x1} ${y1 + dy}, ${x2} ${y2 - dy}, ${x2} ${y2}`;
  }

  // 筛选变化:debounce 300ms 后重载,并重置 maxCount
  function onFilterChange() {
    if (filterTimeout !== undefined) {
      clearTimeout(filterTimeout);
    }
    filterTimeout = setTimeout(() => {
      maxCount = 50;
      cancelHover();
      closeContextMenu();
      hoveredRepoIndex = null;
      resetScroll();
      load();
    }, 300) as unknown as number;
  }

  // 聚焦只改变显示,保留选中提交和滚动位置。
  function toggleRoot(idx: number) {
    const all = allRoots.map((r) => r.index);
    let set = focusedRoots === null ? all.slice() : focusedRoots.slice();
    set = set.includes(idx) ? set.filter((i) => i !== idx) : [...set, idx];
    // 全部都在焦点 → 归一为 null(全亮);否则保留集合(含空集 = 全灰)。
    focusedRoots = all.every((index) => set.includes(index)) ? null : set;
  }

  // 只在切换目标时收起旧详情。amend 锁定目标期间仍可浏览其它仓库的提交。
  $effect(() => {
    if (roots.length && untrack(() => selectedRepoPath) !== activePath) {
      selectedCommit = null;
      selectedRepoPath = activePath;
      detailLoading = false;
    }
  });

  // 初始化或子模块数量变化时重载。
  let prevPath = $state("");
  let prevSubLen = $state(0);
  $effect(() => {
    const subLen = submodules.length;
    if (path && (path !== prevPath || subLen !== prevSubLen)) {
      const pathChanged = path !== prevPath;
      // 同组件内切仓(不销毁)也要保存旧仓快照;销毁路径走 onDestroy。
      if (pathChanged && prevPath) saveSnapshot(prevPath, prevSubLen);
      prevPath = path;
      prevSubLen = subLen;
      if (pathChanged) {
        selectedCommit = null;
        selectedRepoPath = activePath;
        commitMsg = "";
        commitDiffs = [];
        loadBranches();
        const snap = historyCache.get(cacheKey);
        if (snap && snap.subLen === subLen) {
          // 命中快照:先渲染缓存列表 + 恢复滚动位置(0 等待),后台重验证。
          // 不清列表、不重置滚动;loading 仍置位,兼作 loadMore 重入守卫。
          commits = snap.commits;
          mergedRows = snap.mergedRows;
          mergedGraph = snap.mergedGraph;
          allRoots = snap.allRoots;
          focusedRoots = snap.focusedRoots;
          maxCount = snap.maxCount;
          hasMore = snap.hasMore;
          branches = snap.branches;
          selectedBranch = snap.selectedBranch;
          authorFilter = snap.authorFilter;
          grepFilter = snap.grepFilter;
          scrollTop = snap.scrollTop;
          requestAnimationFrame(() => {
            if (scrollEl) scrollEl.scrollTop = snap.scrollTop;
          });
          load(false);
          return;
        }
        maxCount = 50;
        resetScroll();
        authorFilter = "";
        grepFilter = "";
        selectedBranch = "";
      }
      commits = [];
      mergedRows = [];
      mergedGraph = [];
      allRoots = [];
      focusedRoots = null; // 切仓库 / 子仓集变化 → 焦点重置为全亮
      load();
    }
  });
</script>

<svelte:window
  onpointerdown={closeOutsideInteractive}
  onfocusin={closeOutsidePicker}
  onkeydown={onWindowKeydown}
  onresize={onWindowResize}
/>

<div class="history">
  {#if error}
    <pre class="error">{error}</pre>
  {:else if rootWarnings.length}
    <pre class="error" role="status">{rootWarnings.join("\n")}</pre>
  {/if}

  <div class="split">
    <!-- ── 左侧:提交列表 + SVG 图 ── -->
    <aside
      class="commit-list"
      class:expanded={!selectedCommit}
      style={selectedCommit && commitListWidth !== null
        ? `width:${commitListWidth}px`
        : ""}
    >
      <div class="list-header">
        <span class="list-title">提交历史 ({rowCount})</span>
        {#if hasSub && allRoots.length > 1}
          <details class="root-picker" bind:this={rootPicker}>
            <summary
              class:partial={focusedRoots !== null}
              title="筛选高亮显示的仓库和子模块"
            >
              <span class="root-colors" aria-hidden="true">
                {#each allRoots.slice(0, 5) as root (root.index)}
                  <span
                    class="dot"
                    class:off={!isFocused(root.index)}
                    style:background={rootColor(root.index)}
                  ></span>
                {/each}
              </span>
              聚焦 {focusedRoots?.length ?? allRoots.length}/{allRoots.length}
            </summary>
            <div class="root-menu">
              <div class="root-toolbar">
                高亮仓库和子模块
                <button
                  disabled={focusedRoots === null}
                  onclick={() => (focusedRoots = null)}>全部高亮</button
                >
              </div>
              <div class="root-options">
                {#each rootOptions as root (root.index)}
                  <div
                    class="root-option"
                    class:child={root.depth > 0}
                    style:--depth={root.depth}
                  >
                    <label title={root.path}>
                      <input
                        type="checkbox"
                        aria-label={root.label}
                        checked={isFocused(root.index)}
                        onchange={() => toggleRoot(root.index)}
                      />
                      <span class="dot" style:background={rootColor(root.index)}
                      ></span>
                      <span class="root-name">{root.name}</span>
                    </label>
                    <button
                      aria-label={"仅高亮 " + root.label}
                      onclick={() => (focusedRoots = [root.index])}>仅此</button
                    >
                  </div>
                {/each}
              </div>
            </div>
          </details>
        {/if}
        <button
          class="btn-load-more"
          onclick={() => {
            if (!selectedCommit) selectedRepoPath = activePath;
            showReflog = true;
          }}
          disabled={operationInProgress ||
            (!selectedCommit &&
              !!roots.length &&
              !roots.some((root) => root.path === activePath))}
          title="查看 HEAD 走过的历史(reflog),可从中恢复被变基/重置丢掉的状态"
          >Reflog</button
        >
        <div class="header-actions">
          {#if scrollTop > 120}
            <button
              class="btn-load-more btn-header-icon"
              onclick={scrollToTop}
              title="回到提交列表顶部"
              aria-label="回到提交列表顶部">↑</button
            >
          {/if}
          <button
            class="btn-load-more btn-header-icon"
            disabled={loading || operationInProgress}
            onclick={() => refreshHistory()}
            title="刷新提交历史与分支列表"
            aria-label="刷新提交历史与分支列表">↻</button
          >
        </div>
      </div>

      <!-- 筛选栏 -->
      <div class="filter-row">
        <select
          class="filter-input branch-select"
          aria-label="按分支筛选"
          title="选择要查看历史的分支（全部分支=--all，当前分支=HEAD）"
          bind:value={selectedBranch}
          onchange={onBranchChange}
        >
          <option value="">全部分支</option>
          <option value="HEAD">当前分支</option>
          {#each branches as b (b)}
            <option value={b}>{b}</option>
          {/each}
        </select>
        <div class="filter-field">
          <input
            type="text"
            class="filter-input"
            placeholder="作者"
            aria-label="按作者筛选"
            bind:value={authorFilter}
            oninput={onFilterChange}
          />
          {#if authorFilter}
            <button
              type="button"
              class="filter-clear"
              aria-label="清除作者筛选"
              title="清除作者筛选"
              onclick={() => {
                authorFilter = "";
                onFilterChange();
              }}>×</button
            >
          {/if}
        </div>
        <div class="filter-field">
          <input
            type="text"
            class="filter-input"
            placeholder="提交消息关键词"
            aria-label="按提交消息筛选"
            bind:value={grepFilter}
            oninput={onFilterChange}
          />
          {#if grepFilter}
            <button
              type="button"
              class="filter-clear"
              aria-label="清除提交消息筛选"
              title="清除提交消息筛选"
              onclick={() => {
                grepFilter = "";
                onFilterChange();
              }}>×</button
            >
          {/if}
        </div>
      </div>

      {#if hasSub && filtering}
        <div
          class="filter-hint"
          role="status"
          title="多仓筛选结果按提交时间倒序线性排列，不绘制拓扑图"
        >
          多仓筛选：按提交时间线展示（无拓扑图）
        </div>
      {/if}

      {#if rowCount === 0 && !loading}
        <p class="muted">无提交记录</p>
      {:else if hasSub && filtering}
        <!-- 多仓筛选态:退化为按时间排序的线性 chip 列表(无拓扑图) -->
        <div
          class="log-scroll merged"
          class:scrolled-x={scrolledX}
          bind:this={scrollEl}
          bind:clientHeight={_viewportH}
          onscroll={onCommitScroll}
        >
          <div
            class="info-rows"
            style="position:relative;height:{mergedHeight}px;min-width:{contentMinWidth}px"
          >
            {#each visibleMerged as { row, gi } (row.repo_path + row.entry.full_sha)}
              {@const entry = row.entry}
              {@const refs = row.refs ?? []}
              <div
                class="merged-row"
                class:dimmed={!isFocused(row.repo_index)}
                class:selected={selectedCommit?.full_sha === entry.full_sha &&
                  selectedRepoPath === row.repo_path}
                role="button"
                tabindex="0"
                style="position:absolute;top:{gi *
                  ROW_H}px;left:0;right:0;height:{ROW_H}px"
                onclick={() => {
                  cancelHover();
                  void selectCommit(entry, row.repo_path);
                }}
                onkeydown={(e) =>
                  onActivate(e, () => {
                    cancelHover();
                    void selectCommit(entry, row.repo_path);
                  })}
                onmouseenter={(e) =>
                  scheduleHover(e, {
                    entry,
                    repoPath: row.repo_path,
                    repoIndex: row.repo_index,
                    repoLabel: row.repo_label,
                    refs,
                    isMerge: row.is_merge ?? false,
                  })}
                onmouseleave={cancelHover}
                oncontextmenu={(e) =>
                  openCommitContext(e, {
                    entry,
                    repoPath: row.repo_path,
                    repoIndex: row.repo_index,
                    repoLabel: row.repo_label,
                    refs,
                    isMerge: row.is_merge ?? false,
                  })}
              >
                <div class="mr-top">
                  {#if row.repo_label}
                    <span class="repo-chip" title={row.repo_path}
                      >{row.repo_label}</span
                    >
                  {:else}
                    <span class="repo-chip repo-main" title="主仓库">主仓</span>
                  {/if}
                  <span class="log-sha">{entry.sha}</span>
                  {#if refs.length > 0}
                    <span class="ref-badges">
                      {#each refs.slice(0, 3) as ref, i (ref.kind + ":" + ref.name + ":" + i)}
                        <span
                          class={refKindClass(ref)}
                          title={refKindTitle(ref)}>{ref.name}</span
                        >
                      {/each}
                      {#if refs.length > 3}
                        <span
                          class="ref-badge ref-more"
                          title={refs.slice(3).map(refKindTitle).join(", ")}
                          >+{refs.length - 3}</span
                        >
                      {/if}
                    </span>
                  {/if}
                  <span class="mr-msg">{entry.message}</span>
                </div>
                <div class="mr-bot">
                  <span class="mr-author">{entry.author}</span>
                  <span class="mr-dot">·</span>
                  <span class="mr-date">{fmtDate(entry.date)}</span>
                </div>
              </div>
            {/each}
          </div>
        </div>
      {:else}
        <!-- 统一图块:单仓 / 多仓图态共用,由 drawables 驱动(节点 nodeColor、edge edgeColors) -->
        <div
          class="log-scroll"
          class:multi={graphMode}
          class:scrolled-x={scrolledX}
          bind:this={scrollEl}
          bind:clientHeight={_viewportH}
          onscroll={onCommitScroll}
        >
          {#if !filtering}
            <!-- SVG 拓扑图 -->
            <svg
              class="graph-svg"
              width={svgWidth}
              height={svgHeight}
              viewBox="0 0 {svgWidth} {svgHeight}"
              aria-hidden="true"
            >
              <!-- 多仓:左侧 root 彩色 stripe(进 SVG,与图同滚动同对齐) -->
              {#if graphMode}
                {#each visibleRows as { d, gi } (d.repoPath + d.entry.full_sha)}
                  <rect
                    x="0"
                    y={gi * ROW_H}
                    width="2"
                    height={ROW_H}
                    fill={d.nodeColor}
                    opacity={stripeOpacity(d)}
                  >
                    <title>{d.repoPath}</title>
                  </rect>
                {/each}
              {/if}
              <!-- edges:先画连线,再画 node 覆盖 -->
              {#each visibleRows as { d, gi } (d.repoPath + d.entry.full_sha)}
                {#each d.edges as edge, ei}
                  <path
                    d={edgePath(edge, gi)}
                    stroke={d.edgeColors[ei]}
                    stroke-width="1.4"
                    fill="none"
                    stroke-linecap="round"
                    opacity={edgeOpacity(d, ei)}
                  />
                {/each}
              {/each}
              <!-- nodes -->
              {#each visibleRows as { d, gi } (d.repoPath + d.entry.full_sha)}
                {@const cx = laneX(d.lane)}
                {@const cy = gi * ROW_H + ROW_H / 2}
                {#if d.isMerge}
                  <g opacity={nodeOpacity(d)}>
                    <circle
                      class="merge-ring"
                      class:active={selectedCommit?.full_sha ===
                        d.entry.full_sha && selectedRepoPath === d.repoPath}
                      {cx}
                      {cy}
                      r={NODE_R + 2}
                      fill="var(--bg-elevated)"
                      stroke={d.nodeColor}
                      stroke-width="1.4"
                    />
                    <circle {cx} {cy} r={1.3} fill={d.nodeColor} />
                  </g>
                {:else}
                  <circle
                    {cx}
                    {cy}
                    r={NODE_R}
                    fill={d.nodeColor}
                    stroke={d.nodeColor}
                    stroke-width="1"
                    opacity={nodeOpacity(d)}
                    class:active={selectedCommit?.full_sha ===
                      d.entry.full_sha && selectedRepoPath === d.repoPath}
                  />
                {/if}
              {/each}
            </svg>
          {/if}

          <!-- 提交信息列(与 SVG 行对齐) -->
          <div
            class="info-rows"
            style="position:relative;height:{svgHeight}px;min-width:{contentMinWidth}px"
          >
            {#each visibleRows as { d, gi } (d.repoPath + d.entry.full_sha)}
              {@const entry = d.entry}
              <div
                class="log-row"
                class:selected={selectedCommit?.full_sha === entry.full_sha &&
                  selectedRepoPath === d.repoPath}
                class:dimmed={!d.focused}
                role="button"
                tabindex="0"
                style="position:absolute;top:{gi *
                  ROW_H}px;left:0;right:0;height:{ROW_H}px"
                onclick={() => {
                  cancelHover();
                  void selectCommit(entry, d.repoPath);
                }}
                onkeydown={(e) =>
                  onActivate(e, () => {
                    cancelHover();
                    void selectCommit(entry, d.repoPath);
                  })}
                onmouseenter={(e) => {
                  if (graphMode) hoveredRepoIndex = d.repoIndex;
                  scheduleHover(e, {
                    entry,
                    repoPath: d.repoPath,
                    repoIndex: d.repoIndex,
                    repoLabel: d.repoLabel,
                    refs: d.refs,
                    isMerge: d.isMerge,
                  });
                }}
                onmouseleave={() => {
                  cancelHover();
                  if (graphMode && hoveredRepoIndex === d.repoIndex) {
                    hoveredRepoIndex = null;
                  }
                }}
                oncontextmenu={(e) =>
                  openCommitContext(e, {
                    entry,
                    repoPath: d.repoPath,
                    repoIndex: d.repoIndex,
                    repoLabel: d.repoLabel,
                    refs: d.refs,
                    isMerge: d.isMerge,
                  })}
              >
                <div class="log-top">
                  <span class="log-sha">{entry.sha}</span>
                  {#if d.refs.length > 0}
                    <span class="ref-badges">
                      {#each d.refs.slice(0, 3) as ref, i (ref.kind + ":" + ref.name + ":" + i)}
                        <span
                          class={refKindClass(ref)}
                          title={refKindTitle(ref)}>{ref.name}</span
                        >
                      {/each}
                      {#if d.refs.length > 3}
                        <span
                          class="ref-badge ref-more"
                          title={d.refs.slice(3).map(refKindTitle).join(", ")}
                          >+{d.refs.length - 3}</span
                        >
                      {/if}
                    </span>
                  {/if}
                  <span class="log-msg">{entry.message}</span>
                </div>
                <div class="log-bot">
                  <span class="log-author">{entry.author}</span>
                  <span class="log-dot">·</span>
                  <span class="log-date">{fmtDate(entry.date)}</span>
                  {#if graphMode}
                    <span class="repo-tag" title={d.repoPath}>
                      <span class="repo-dot" style:background={d.nodeColor}
                      ></span>
                      {formatRepoShortLabel(d.repoLabel, d.repoPath)}
                    </span>
                  {/if}
                </div>
              </div>
            {/each}
          </div>
        </div>
      {/if}

      {#if loading}
        <p class="muted">加载中…</p>
      {/if}
    </aside>

    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    {#if selectedCommit}
      <div
        class="split-handle"
        data-split="history"
        role="separator"
        aria-orientation="vertical"
        aria-label="调整提交列表宽度"
        title="拖拽调整宽度，双击复位"
        tabindex="0"
        onpointerdown={startHistoryResize}
        ondblclick={resetHistoryWidth}
        onkeydown={(e) => {
          if (e.key === "ArrowLeft") {
            e.preventDefault();
            nudgeHistoryWidth(-16);
          } else if (e.key === "ArrowRight") {
            e.preventDefault();
            nudgeHistoryWidth(16);
          }
        }}
      >
        <span class="split-grip" aria-hidden="true"></span>
      </div>

      <!-- ── 右侧:提交详情 ── -->
      <section class="detail-view">
        {#if selectedCommit}
          <!-- 提交信息头部 -->
          <div class="commit-header">
            <div class="commit-title-row">
              <h3 class="commit-title">{selectedCommit.message}</h3>
              <button
                class="detail-close-btn"
                disabled={operationInProgress}
                onclick={clearCommitSelection}
                title="关闭右侧详情"
                aria-label="关闭右侧详情">✕</button
              >
            </div>
            <div class="commit-meta">
              {#if selectedRepoLabel}
                <div class="meta-row">
                  <span class="meta-label">仓库</span>
                  <span class="meta-repo" title={selectedRepoPath}
                    >{selectedRepoLabel}</span
                  >
                </div>
              {/if}
              <div class="meta-row">
                <span class="meta-label">SHA</span>
                <span class="meta-sha" title={selectedCommit.full_sha}
                  >{selectedCommit.full_sha}</span
                >
              </div>
              <div class="meta-row">
                <span class="meta-label">作者</span>
                <span class="meta-author">{selectedCommit.author}</span>
              </div>
              <div class="meta-row">
                <span class="meta-label">日期</span>
                <span class="meta-date">{fmtDate(selectedCommit.date)}</span>
              </div>
            </div>
            <div class="commit-toolbar">
              <button
                class="btn-action"
                disabled={operationInProgress}
                onclick={() => doOperation("repo_cherry_pick")}
                title="把该提交拣选应用到当前分支（git cherry-pick）"
                >Cherry-pick</button
              >
              <button
                class="btn-action"
                disabled={operationInProgress}
                onclick={() => doOperation("repo_revert")}
                title="生成一个撤销该提交改动的新提交（git revert）"
                >Revert</button
              >
              <button
                class="btn-action"
                disabled={operationInProgress}
                onclick={doCheckout}
                title="检出该提交，进入 detached HEAD（git checkout <sha>）"
                >检出</button
              >
              <button
                class="btn-action btn-reset"
                class:active={resetting}
                disabled={operationInProgress}
                onclick={() => (resetting = !resetting)}
                title="把当前分支重置到该提交（git reset）">重置到此</button
              >
              <button
                class="btn-action btn-tag"
                class:active={tagging}
                disabled={operationInProgress}
                onclick={() => (tagging = !tagging)}
                title="在该提交创建 tag（git tag）">打 Tag</button
              >
              <button
                class="btn-action"
                disabled={operationInProgress}
                onclick={() => (rebasing = true)}
                title="从该提交起交互式变基：reword/squash/fixup/drop/重排（git rebase -i）"
                >交互式变基</button
              >
              <button
                class="btn-copy"
                onclick={copySha}
                title="复制该提交的完整 SHA"
                >{copied ? "已复制 ✓" : "复制 SHA"}</button
              >
            </div>
          </div>

          {#if resetting}
            <div class="reset-panel">
              <p class="reset-title">
                把当前分支重置到 <code>{selectedCommit.sha}</code>：
              </p>
              <label class="reset-mode">
                <input
                  type="radio"
                  name="resetmode"
                  disabled={operationInProgress}
                  value="Mixed"
                  bind:group={resetMode}
                />
                <span>
                  <b>混合（默认）</b>
                  <small>移动分支指针，改动退回工作区（未暂存），不丢失</small>
                </span>
              </label>
              <label class="reset-mode">
                <input
                  type="radio"
                  name="resetmode"
                  disabled={operationInProgress}
                  value="Soft"
                  bind:group={resetMode}
                />
                <span>
                  <b>软</b>
                  <small>移动分支指针，改动保留在暂存区</small>
                </span>
              </label>
              <label class="reset-mode">
                <input
                  type="radio"
                  name="resetmode"
                  disabled={operationInProgress}
                  value="Hard"
                  bind:group={resetMode}
                />
                <span>
                  <b>硬</b>
                  <small class="reset-danger"
                    >移动分支指针，丢弃工作区与暂存区改动（不可恢复）</small
                  >
                </span>
              </label>
              <div class="reset-actions">
                <button
                  class="btn-reset-confirm"
                  class:danger={resetMode === "Hard"}
                  disabled={operationInProgress}
                  onclick={doReset}>确认重置</button
                >
                <button
                  class="btn-reset-cancel"
                  disabled={operationInProgress}
                  onclick={() => (resetting = false)}>取消</button
                >
              </div>
            </div>
          {/if}

          {#if tagging}
            <div class="tag-panel">
              <p class="tag-title">
                在 <code>{selectedCommit.sha}</code> 创建 tag：
              </p>
              <div class="tag-inputs">
                <input
                  class="tag-name"
                  type="text"
                  bind:value={tagName}
                  placeholder="tag 名称"
                  disabled={operationInProgress}
                />
                <input
                  class="tag-msg"
                  type="text"
                  bind:value={tagMessage}
                  placeholder="注释(可选,留空为轻量标签)"
                  disabled={operationInProgress}
                  onkeydown={(e) => e.key === "Enter" && doTag()}
                />
              </div>
              <div class="tag-actions">
                <button
                  class="btn-tag-confirm"
                  disabled={operationInProgress || !tagName.trim()}
                  onclick={doTag}>创建</button
                >
                <button
                  class="btn-tag-cancel"
                  disabled={operationInProgress}
                  onclick={() => (tagging = false)}>取消</button
                >
              </div>
            </div>
          {/if}

          {#if operationError}
            <pre class="error">{operationError}</pre>
          {/if}

          <!-- 完整提交消息 -->
          {#if commitMsg}
            <pre class="commit-message">{commitMsg}</pre>
          {/if}

          <!-- 文件 diff -->
          {#if detailLoading}
            <p class="muted">加载 diff…</p>
          {:else if detailError}
            <pre class="error">{detailError}</pre>
          {:else if commitDiffs.length === 0}
            <p class="muted">无文件改动</p>
          {:else}
            {#if submoduleDiffs.length > 0}
              <div class="sub-changes">
                {#each submoduleDiffs as f (f.path)}
                  {@const r = subRange(f)}
                  <div class="sub-change">
                    <div class="sub-change-head">
                      <span class="sub-tag">子模块</span>
                      <span class="sub-path">{f.path}</span>
                      <span class="sub-range">
                        {r.old ? r.old.slice(0, 8) : "（新增）"} → {r.new
                          ? r.new.slice(0, 8)
                          : "（移除）"}
                      </span>
                    </div>
                    {#if submoduleRanges[f.path] === undefined}
                      {#if r.old && r.new}
                        <p class="sub-none">加载区间提交…</p>
                      {/if}
                    {:else if submoduleRanges[f.path].length}
                      <ul class="sub-commit-list">
                        {#each submoduleRanges[f.path] as c (c.full_sha)}
                          <li class="sub-commit">
                            <span class="sub-c-sha">{c.sha}</span>
                            <span class="sub-c-msg" title={c.message}
                              >{c.message}</span
                            >
                            <span class="sub-c-meta"
                              >{c.author} · {fmtDate(c.date)}</span
                            >
                          </li>
                        {/each}
                      </ul>
                    {:else}
                      <p class="sub-none">
                        无法列出区间提交（子仓未拉取或为回退）
                      </p>
                    {/if}
                  </div>
                {/each}
              </div>
            {/if}
            {#if normalDiffs.length > 0}
              <div class="diff-list">
                <DiffView
                  files={normalDiffs}
                  repoPath={selectedRepoPath}
                  revision={selectedCommit.full_sha}
                  onFileHistory={(fp) => onFileHistory?.(fp, selectedRepoPath)}
                />
              </div>
            {/if}
          {/if}
        {/if}
      </section>
    {/if}
  </div>

  <!-- ── 交互式变基编辑器(冲突交独立窗口解决,完成则刷新) ── -->
  {#if rebasing && selectedCommit}
    <RebaseTodoView
      path={selectedRepoPath}
      fromSha={selectedCommit.full_sha}
      onClose={() => (rebasing = false)}
      onConflict={() => {
        rebasing = false;
        void invoke("open_conflict_window", { path: selectedRepoPath });
      }}
      onDone={() => {
        rebasing = false;
        void load();
      }}
    />
  {/if}

  <!-- ── Reflog:HEAD 历史查看/恢复 ── -->
  {#if showReflog}
    <ReflogView
      path={selectedRepoPath}
      repoLabel={selectedRepoLabel}
      onChanged={() => void load()}
      onClose={() => (showReflog = false)}
    />
  {/if}

  <!-- ── 延迟悬浮预览卡片 ── -->
  {#if hoverInfo}
    <div
      class="commit-popover"
      role="tooltip"
      bind:clientWidth={popoverW}
      bind:clientHeight={popoverH}
      style="left:{popoverPos.x}px;top:{popoverPos.y}px"
    >
      {#if hasSub}
        <div class="pop-repo">
          <span class="dot" style:background={rootColor(hoverInfo.repoIndex)}
          ></span>
          <span class="pop-repo-name" title={hoverInfo.repoPath}
            >{hoverInfo.repoLabel || "主仓"}</span
          >
        </div>
      {/if}
      {#if hoverInfo.isMerge || hoverInfo.refs.length > 0}
        <div class="pop-badges">
          {#if hoverInfo.isMerge}
            <span class="pop-merge">Merge 提交</span>
          {/if}
          {#each hoverInfo.refs as ref, i (ref.kind + ":" + ref.name + ":" + i)}
            <span class={refKindClass(ref)} title={refKindTitle(ref)}
              >{ref.name}</span
            >
          {/each}
        </div>
      {/if}
      <div class="pop-msg">{hoverInfo.entry.message}</div>
      <div class="pop-meta">
        <span title={hoverInfo.entry.author}>{hoverInfo.entry.author}</span>
        <span class="pop-dot">·</span>
        <span>{hoverInfo.entry.date}</span>
      </div>
      <div class="pop-sha" title={hoverInfo.entry.full_sha}>
        <span>{hoverInfo.entry.full_sha}</span>
      </div>
    </div>
  {/if}

  <!-- ── 提交行右键菜单 ── -->
  {#if ctxMenu}
    <div
      class="commit-ctx-menu"
      role="menu"
      tabindex="-1"
      bind:this={ctxMenuEl}
      bind:clientWidth={ctxW}
      bind:clientHeight={ctxH}
      style="left:{ctxPos.x}px;top:{ctxPos.y}px"
      oncontextmenu={(e) => e.preventDefault()}
    >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxViewDetail}
        title="在右侧查看该提交详情与文件改动">查看详情</button
      >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        onclick={() => ctxCopySha(true)}
        title={ctxMenu.entry.sha}>复制短 SHA</button
      >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        onclick={() => ctxCopySha(false)}
        title={ctxMenu.entry.full_sha}>复制完整 SHA</button
      >
      <div class="ctx-sep" role="separator"></div>
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxCherryPick}
        title="把该提交拣选应用到当前分支（git cherry-pick）"
        >Cherry-pick</button
      >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxRevert}
        title="生成一个撤销该提交改动的新提交（git revert）">Revert</button
      >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxCheckout}
        title="检出该提交，进入 detached HEAD（git checkout <sha>）"
        >检出提交</button
      >
      <div class="ctx-sep" role="separator"></div>
      <button
        type="button"
        class="ctx-item ctx-reset"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxReset}
        title="选中该提交并展开重置模式面板（git reset）">重置到此</button
      >
      <button
        type="button"
        class="ctx-item ctx-tag"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxTag}
        title="选中该提交并展开打 Tag 面板（git tag）">打 Tag</button
      >
      <button
        type="button"
        class="ctx-item"
        role="menuitem"
        disabled={operationInProgress}
        onclick={ctxRebase}
        title="选中该提交并打开交互式变基编辑器（git rebase -i）"
        >交互式变基</button
      >
      {#if hasSub && allRoots.length > 1}
        <div class="ctx-sep" role="separator"></div>
        <button
          type="button"
          class="ctx-item ctx-focus"
          role="menuitem"
          onclick={ctxFocusRepo}
          title={ctxMenu.repoPath}>仅聚焦此仓库</button
        >
      {/if}
    </div>
  {/if}
</div>

<style>
  .history {
    display: flex;
    flex-direction: column;
    flex: 1;
    overflow: hidden;
  }
  .error {
    max-height: 15vh;
    overflow: auto;
    background: rgba(var(--error-rgb), 0.12);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 8px 14px;
    color: var(--color-error);
    white-space: pre-wrap;
    font-size: 12px;
    margin: 0;
  }
  .split {
    display: flex;
    flex: 1;
    overflow: hidden;
  }

  /* ── 左侧提交列表 ── */
  .commit-list {
    width: 420px;
    flex-shrink: 0;
    border-right: 1px solid var(--border-default);
    overflow-y: auto;
    background: var(--bg-base);
    display: flex;
    flex-direction: column;
  }
  .commit-list.expanded {
    flex: 1;
    width: auto;
    max-width: none;
    min-width: 0;
    border-right: none;
  }
  .list-header {
    position: relative;
    gap: 6px;
    display: flex;
    flex-wrap: wrap;
    row-gap: 4px;
    align-items: center;
    justify-content: space-between;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
  }
  .list-title {
    margin-right: auto;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
    white-space: nowrap;
    flex-shrink: 0;
  }
  .btn-load-more {
    background: var(--bg-hover);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 10px;
    white-space: nowrap;
    flex-shrink: 0;
  }
  .btn-load-more.btn-header-icon {
    padding: 3px 6px;
    min-width: 24px;
  }
  .btn-load-more:hover {
    background: var(--bg-hover);
  }
  .btn-load-more:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .header-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }

  /* ── 筛选栏 ── */
  .filter-row {
    display: flex;
    gap: 6px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
  }
  .filter-input {
    flex: 1;
    min-width: 0;
    background: var(--bg-surface);
    border: 1px solid var(--bg-hover);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 4px 6px;
  }
  .filter-input:focus {
    outline: none;
    border-color: var(--accent-cyan);
  }
  .filter-input::placeholder {
    color: var(--text-muted);
  }
  .branch-select {
    flex: 0 1 92px;
    min-width: 76px;
    cursor: pointer;
    appearance: auto;
  }
  .filter-field {
    position: relative;
    flex: 1;
    min-width: 0;
    display: flex;
  }
  .filter-field .filter-input {
    flex: 1;
    width: 100%;
    min-width: 0;
    padding-right: 22px;
    box-sizing: border-box;
  }
  .filter-clear {
    position: absolute;
    right: 3px;
    top: 50%;
    transform: translateY(-50%);
    width: 18px;
    height: 18px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 50%;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 14px;
    line-height: 1;
    padding: 0;
  }
  .filter-clear:hover {
    color: var(--text-primary);
    background: var(--bg-hover);
  }
  .filter-hint {
    flex-shrink: 0;
    padding: 4px 10px;
    font-size: 11px;
    color: var(--text-muted);
    background: rgba(var(--cyan-rgb), 0.06);
    border-bottom: 1px solid var(--border-default);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* ── SVG + 信息行(同滚容器) ── */
  .log-scroll {
    display: flex;
    flex: 1;
    overflow-y: auto;
    overflow-x: auto;
    overscroll-behavior: contain;
  }

  .graph-svg {
    flex-shrink: 0;
    display: block;
    position: sticky;
    left: 0;
    z-index: 2;
    background: var(--bg-base);
  }

  .info-rows {
    flex: 1;
    min-width: 0;
  }

  /* 多仓图态:图可能很宽 → 横向滚动;给信息列 min-width 防被压成 0(否则不出横滚条)。 */
  .log-scroll.multi {
    overflow-x: auto;
  }

  .log-row {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 2px;
    padding: 5px 8px 5px 4px;
    cursor: pointer;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    border-bottom: 1px solid var(--border-subtle, rgba(255, 255, 255, 0.04));
    height: 44px;
    box-sizing: border-box;
    overflow: visible;
  }
  .log-row:hover {
    background: var(--bg-surface);
    cursor: pointer;
  }
  .log-row.selected {
    background: rgba(var(--cyan-rgb), 0.15);
  }
  /* 多仓聚焦:未聚焦仓的提交行灰显(仍在位、可点选);选中/hover 时恢复清晰。 */
  .dimmed {
    opacity: 0.4;
  }
  .dimmed:hover,
  .dimmed.selected {
    opacity: 1;
  }
  .log-top {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .log-bot {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-left: 2px;
    color: var(--text-muted);
    font-size: 11px;
  }
  .log-sha {
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .log-author {
    color: var(--text-muted);
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .log-date {
    color: var(--text-muted);
    flex-shrink: 0;
  }
  .log-msg {
    flex: 0 0 auto;
    min-width: 0;
    color: var(--text-primary);
    white-space: nowrap;
  }
  .ref-badges {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    flex-shrink: 0;
  }
  .ref-badge {
    display: inline-block;
    max-width: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 10px;
    line-height: 16px;
    padding: 0 5px;
    border-radius: 8px;
    border: 1px solid transparent;
    flex-shrink: 0;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
  }
  .ref-head {
    color: var(--accent-neon);
    background: rgba(var(--neon-rgb), 0.18);
    border-color: rgba(var(--cyan-rgb), 0.45);
    box-shadow: 0 0 0 1px rgba(var(--cyan-rgb), 0.12) inset;
  }
  .ref-local {
    color: var(--accent-cyan);
    background: rgba(var(--cyan-rgb), 0.14);
    border-color: rgba(var(--cyan-rgb), 0.3);
  }
  .ref-remote {
    color: var(--accent-purple);
    background: rgba(var(--purple-rgb), 0.14);
    border-color: rgba(var(--purple-rgb), 0.3);
  }
  .ref-tag {
    color: var(--accent-gold);
    background: rgba(var(--gold-rgb), 0.14);
    border-color: rgba(var(--gold-rgb), 0.3);
  }
  .ref-more {
    color: var(--text-muted);
    background: var(--bg-hover);
    border-color: var(--border-default);
  }
  .repo-tag {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    flex-shrink: 0;
    max-width: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 10px;
    color: var(--text-muted);
    padding: 0 4px;
    border: 1px solid var(--border-subtle, rgba(255, 255, 255, 0.06));
    border-radius: 3px;
  }
  .repo-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    flex-shrink: 0;
  }
  .log-dot {
    opacity: 0.5;
  }

  /* ── 合并视图:仓库标识 chip ── */
  .repo-chip {
    flex-shrink: 0;
    max-width: 120px;
    overflow: hidden;
    text-overflow: ellipsis;
    background: rgba(var(--purple-rgb), 0.14);
    color: var(--purple-text);
    font-size: 10px;
    border-radius: 4px;
    padding: 1px 6px;
  }
  .repo-chip.repo-main {
    background: rgba(var(--cyan-rgb), 0.14);
    color: var(--accent-cyan);
  }

  /* 聚焦菜单浮在列表上方,展开时也保留图的位置。 */
  .root-picker summary {
    display: flex;
    align-items: center;
    gap: 5px;
    list-style: none;
    white-space: nowrap;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
    color: var(--text-primary);
    background: var(--bg-surface);
    padding: 3px 7px;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    cursor: pointer;
  }
  .root-picker summary::-webkit-details-marker {
    display: none;
  }
  :global(body[data-theme="transparent"]) .root-picker summary {
    background: var(--bg-elevated);
  }
  .root-picker summary::after {
    content: "";
    width: 5px;
    height: 5px;
    margin: 0 1px 3px 2px;
    border: solid currentColor;
    border-width: 0 1.5px 1.5px 0;
    transform: rotate(45deg);
  }
  .root-picker[open] summary::after {
    transform: translateY(3px) rotate(225deg);
  }
  .root-picker[open] summary,
  .root-picker summary:hover,
  .root-picker summary.partial {
    border-color: var(--accent-cyan);
  }
  .root-colors {
    display: flex;
    gap: 2px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex-shrink: 0;
  }
  .root-colors .dot {
    width: 6px;
    height: 6px;
  }
  .dot.off {
    opacity: 0.22;
  }
  .root-menu {
    position: absolute;
    z-index: 5;
    top: calc(100% - 3px);
    inset-inline: 10px;
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-md);
    box-shadow: 0 8px 28px rgba(0, 0, 0, 0.32);
    font-size: 12px;
  }
  .root-toolbar,
  .root-option,
  .root-option label {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .root-toolbar {
    justify-content: space-between;
    color: var(--text-secondary);
    padding: 6px 10px 6px 13px;
    border-bottom: 1px solid var(--border-default);
  }
  .root-menu button {
    background: transparent;
    border: none;
    padding: 3px 6px;
    color: var(--accent-cyan);
    cursor: pointer;
    font-size: 11px;
    flex-shrink: 0;
  }
  .root-menu button:disabled {
    cursor: default;
    color: var(--text-muted);
  }
  .root-options {
    max-height: 50vh;
    overflow-y: auto;
    padding: 4px;
  }
  .root-option {
    padding: 0 6px 0 calc(9px + min(var(--depth), 5) * 18px);
    border-radius: 4px;
    color: var(--text-primary);
  }
  .root-option.child {
    color: var(--text-secondary);
  }
  .root-option:hover,
  .root-option:focus-within {
    background: var(--bg-hover);
  }
  .root-option label {
    flex: 1;
    min-width: 0;
    min-height: 29px;
    cursor: pointer;
  }
  .root-option input {
    margin: 0;
    cursor: pointer;
    accent-color: var(--accent-cyan);
  }
  .root-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .root-option:not(:hover, :focus-within) button {
    opacity: 0;
  }

  /* ── 合并视图:两行布局(主行 chip+sha+msg / 副行 作者·日期) ── */
  .merged-row {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 2px;
    padding: 5px 8px;
    cursor: pointer;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    border-bottom: 1px solid var(--border-subtle, rgba(255, 255, 255, 0.04));
    /* 固定行高(= JS ROW_H),配合虚拟滚动的绝对定位;box-sizing 含 padding/border。 */
    height: 44px;
    box-sizing: border-box;
    overflow: visible;
  }
  .merged-row:hover {
    background: var(--bg-surface);
  }
  .merged-row.selected {
    background: rgba(var(--cyan-rgb), 0.15);
  }
  .mr-top {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .mr-msg {
    flex: 0 0 auto;
    min-width: 0;
    color: var(--text-primary);
    white-space: nowrap;
  }
  .mr-bot {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-left: 2px;
    color: var(--text-muted);
    font-size: 11px;
  }
  .mr-author {
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mr-dot {
    opacity: 0.5;
  }
  .meta-repo {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--purple-text);
    font-size: 11px;
    word-break: break-all;
  }

  /* ── 分栏手柄抓手 ── */
  .split-handle {
    display: flex;
    align-items: center;
    justify-content: center;
    align-self: stretch;
    cursor: col-resize;
    z-index: 6;
  }
  .split-grip {
    position: absolute;
    top: 50%;
    left: 50%;
    width: 2px;
    height: 28px;
    transform: translate(-50%, -50%);
    border-radius: 1px;
    pointer-events: none;
    background: repeating-linear-gradient(
      to bottom,
      var(--text-muted) 0 3px,
      transparent 3px 6px
    );
    opacity: 0.55;
  }
  .split-handle:hover .split-grip,
  .split-handle:focus-visible .split-grip,
  :global(body.split-resizing) .split-grip {
    opacity: 1;
  }

  /* ── 悬浮预览卡片 ── */
  .commit-popover {
    position: fixed;
    z-index: 60;
    pointer-events: none;
    box-sizing: border-box;
    width: max-content;
    max-width: min(440px, calc(100vw - 24px));
    padding: 9px 11px;
    background: var(--bg-elevated);
    color: var(--text-primary);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.42);
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    line-height: 1.5;
  }
  .pop-repo {
    display: flex;
    align-items: center;
    gap: 5px;
    margin-bottom: 4px;
    color: var(--text-secondary);
    font-size: 11px;
  }
  .pop-repo .dot {
    width: 7px;
    height: 7px;
  }
  .pop-repo-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pop-badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    margin-bottom: 5px;
  }
  .pop-merge {
    font-size: 10px;
    line-height: 16px;
    padding: 0 5px;
    border-radius: 8px;
    color: var(--accent-gold);
    background: rgba(var(--gold-rgb), 0.16);
    border: 1px solid rgba(var(--gold-rgb), 0.35);
  }
  .pop-msg {
    white-space: pre-wrap;
    word-break: break-word;
    color: var(--text-primary);
  }
  .pop-meta {
    display: flex;
    align-items: center;
    gap: 5px;
    margin-top: 6px;
    color: var(--text-muted);
    font-size: 11px;
  }
  .pop-dot {
    opacity: 0.5;
  }
  .pop-sha {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 3px;
    color: var(--accent-gold);
    font-size: 10px;
    word-break: break-all;
  }

  /* ── 提交行右键菜单 ── */
  .commit-ctx-menu {
    position: fixed;
    z-index: 70;
    min-width: 168px;
    max-width: min(260px, calc(100vw - 16px));
    padding: 4px;
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.42);
    display: flex;
    flex-direction: column;
    font-size: 12px;
  }
  .ctx-item {
    display: flex;
    align-items: center;
    width: 100%;
    text-align: left;
    padding: 5px 9px;
    border: none;
    border-radius: 4px;
    background: transparent;
    color: var(--text-primary);
    cursor: pointer;
    font-family: inherit;
    font-size: 12px;
    white-space: nowrap;
  }
  .ctx-item:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .ctx-item:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .ctx-reset {
    color: var(--accent-gold);
  }
  .ctx-tag {
    color: var(--accent-neon);
  }
  .ctx-focus {
    color: var(--accent-cyan);
  }
  .ctx-sep {
    height: 1px;
    margin: 4px 6px;
    background: var(--border-default);
  }

  /* ── 右侧详情 ── */
  .detail-view {
    flex: 1;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 16px 20px;
  }
  .commit-header {
    margin-bottom: 16px;
  }
  .commit-title-row {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 10px;
    margin-bottom: 4px;
  }
  .detail-close-btn {
    flex-shrink: 0;
    padding: 3px 8px;
    font-size: 12px;
    line-height: 1;
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    color: var(--text-secondary);
    cursor: pointer;
    transition: all 0.15s;
  }
  .detail-close-btn:hover:not(:disabled) {
    border-color: var(--color-error);
    color: var(--color-error);
    background: var(--danger-bg-soft);
  }
  .detail-close-btn:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .commit-title {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
    color: var(--text-primary);
    line-height: 1.4;
    word-break: break-word;
  }
  .commit-toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 10px 0;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--border-default);
  }
  .btn-action {
    background: transparent;
    border: 1px solid rgba(var(--cyan-rgb), 0.3);
    border-radius: 4px;
    color: var(--accent-cyan);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 10px;
    transition: all 0.15s;
  }
  .btn-action:hover:not(:disabled) {
    background: rgba(var(--cyan-rgb), 0.15);
    border-color: var(--accent-cyan);
  }
  .btn-action:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .btn-reset {
    border-color: rgba(var(--gold-rgb), 0.3);
    color: var(--accent-gold);
  }
  .btn-reset:hover:not(:disabled) {
    background: rgba(var(--gold-rgb), 0.12);
    border-color: var(--accent-gold);
  }
  .btn-reset.active {
    background: rgba(var(--gold-rgb), 0.2);
  }

  /* ── 重置面板 ── */
  .reset-panel {
    background: var(--bg-elevated);
    border: 1px solid rgba(var(--gold-rgb), 0.15);
    border-radius: 6px;
    padding: 12px 14px;
    margin-bottom: 14px;
  }
  .reset-title {
    margin: 0 0 8px;
    font-size: 12px;
    color: var(--text-secondary);
  }
  .reset-title code {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
  }
  .reset-mode {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 5px 0;
    cursor: pointer;
  }
  .reset-mode input {
    margin-top: 3px;
    flex-shrink: 0;
  }
  .reset-mode span {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .reset-mode b {
    font-size: 12px;
    color: var(--text-primary);
    font-weight: 600;
  }
  .reset-mode small {
    font-size: 11px;
    color: var(--text-muted);
  }
  .reset-mode .reset-danger {
    color: var(--color-error);
  }
  .reset-actions {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .btn-reset-confirm {
    background: rgba(var(--gold-rgb), 0.12);
    border: 1px solid rgba(var(--gold-rgb), 0.25);
    border-radius: 4px;
    color: #fff;
    cursor: pointer;
    font-size: 12px;
    padding: 5px 14px;
  }
  .btn-reset-confirm:hover:not(:disabled) {
    background: rgba(var(--gold-rgb), 0.18);
  }
  .btn-reset-confirm.danger {
    background: rgba(var(--error-rgb), 0.25);
    border-color: rgba(var(--error-rgb), 0.4);
  }
  .btn-reset-confirm.danger:hover:not(:disabled) {
    background: var(--color-error);
  }
  .btn-reset-confirm:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .btn-reset-cancel {
    background: var(--border-default);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 12px;
    padding: 5px 14px;
  }
  .btn-reset-cancel:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .btn-tag {
    border-color: rgba(var(--neon-rgb), 0.3);
    color: var(--accent-neon);
  }
  .btn-tag:hover:not(:disabled) {
    background: rgba(var(--neon-rgb), 0.12);
    border-color: var(--accent-neon);
  }
  .btn-tag.active {
    background: rgba(var(--neon-rgb), 0.2);
  }

  /* ── 打 Tag 面板 ── */
  .tag-panel {
    background: var(--bg-elevated);
    border: 1px solid rgba(var(--neon-rgb), 0.15);
    border-radius: 6px;
    padding: 12px 14px;
    margin-bottom: 14px;
  }
  .tag-title {
    margin: 0 0 8px;
    font-size: 12px;
    color: var(--text-secondary);
  }
  .tag-title code {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
  }
  .tag-inputs {
    display: flex;
    gap: 8px;
  }
  .tag-name,
  .tag-msg {
    background: var(--bg-surface);
    border: 1px solid var(--bg-hover);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 5px 8px;
    min-width: 0;
  }
  .tag-name {
    flex: 0 0 140px;
  }
  .tag-msg {
    flex: 1;
  }
  .tag-name:disabled,
  .tag-msg:disabled {
    opacity: 0.5;
  }
  .tag-actions {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .btn-tag-confirm {
    background: rgba(var(--neon-rgb), 0.12);
    border: 1px solid rgba(var(--neon-rgb), 0.25);
    border-radius: 4px;
    color: #fff;
    cursor: pointer;
    font-size: 12px;
    padding: 5px 14px;
  }
  .btn-tag-confirm:hover:not(:disabled) {
    background: rgba(var(--neon-rgb), 0.18);
  }
  .btn-tag-confirm:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .btn-tag-cancel {
    background: var(--border-default);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 12px;
    padding: 5px 14px;
  }
  .btn-tag-cancel:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .btn-copy {
    flex-shrink: 0;
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 11px;
    padding: 3px 10px;
    transition: all 0.15s;
  }
  .btn-copy:hover {
    background: var(--bg-hover);
    border-color: var(--text-secondary);
    color: var(--text-secondary);
  }
  .commit-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 12px;
    color: var(--text-muted);
    margin-bottom: 10px;
  }
  .meta-row {
    display: flex;
    gap: 12px;
    align-items: baseline;
  }
  .meta-label {
    flex-shrink: 0;
    width: 28px;
    color: var(--text-muted);
    font-size: 11px;
  }
  .meta-sha {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
    font-size: 11px;
    word-break: break-all;
  }
  .meta-author {
    color: var(--text-secondary);
  }
  .meta-date {
    color: var(--text-muted);
  }
  .commit-message {
    margin: 0 0 20px;
    padding: 12px;
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: 6px;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    line-height: 1.55;
    color: var(--text-secondary);
    white-space: pre-wrap;
    word-break: break-word;
  }

  /* ── 子模块变更(展开区间提交) ── */
  .sub-changes {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-bottom: 12px;
  }
  .sub-change {
    border: 1px solid var(--border-default);
    border-radius: 6px;
    background: var(--bg-surface);
    overflow: hidden;
  }
  .sub-change-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 12px;
    background: var(--bg-surface);
    border-bottom: 1px solid var(--border-default);
    font-size: 12px;
  }
  .sub-tag {
    background: rgba(var(--purple-rgb), 0.12);
    color: var(--purple-text);
    font-size: 10px;
    border-radius: 4px;
    padding: 1px 6px;
    flex-shrink: 0;
  }
  .sub-path {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--text-primary);
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub-range {
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .sub-commit-list {
    list-style: none;
    margin: 0;
    padding: 4px 0;
  }
  .sub-commit {
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 4px 12px;
    font-family:
      "JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .sub-c-sha {
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .sub-c-msg {
    flex: 1;
    color: var(--text-primary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub-c-meta {
    color: var(--text-muted);
    flex-shrink: 0;
    font-size: 11px;
  }
  .sub-none {
    color: var(--text-muted);
    font-size: 12px;
    padding: 6px 12px;
    margin: 0;
  }

  /* ── Diff 列表 ── */
  .diff-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
    padding: 4px 14px;
  }
</style>

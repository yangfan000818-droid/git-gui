<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { emit, listen, type UnlistenFn } from "@tauri-apps/api/event";
  import { applyAppearance } from "$lib/appearance";
  import { watchGlassRegions } from "$lib/glass";
  import { installCyberEffects } from "$lib/cyberEffects";
  import {
    beginSplitResize,
    clampSplitWidth,
    clearStoredWidth,
    readStoredWidth,
    storeWidth,
  } from "$lib/split";
  import { hasPendingConflict } from "$lib/conflictState";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { open, ask } from "@tauri-apps/plugin-dialog";
  import { onMount } from "svelte";
  import UpdateView from "$lib/UpdateView.svelte";
  import HistoryView from "$lib/HistoryView.svelte";
  import PushDialog from "$lib/PushDialog.svelte";
  import PrecommitCheckDialog from "$lib/PrecommitCheckDialog.svelte";
  import AskpassDialog from "$lib/AskpassDialog.svelte";
  import DiffView from "$lib/DiffView.svelte";
  import FileTree from "$lib/FileTree.svelte";
  import FileViewer from "$lib/FileViewer.svelte";
  import {
    type ChangelistStore,
    type Changelist,
    CL_DEFAULT,
    loadStore as loadCLStore,
    saveStore as saveCLStore,
    ensureRepo as ensureRepoCL,
    syncFiles as syncCLFiles,
    clOf as clOfFile,
    newId as newCLId,
  } from "$lib/changelists";
  import ProjectPicker from "$lib/ProjectPicker.svelte";
  import FileHistory from "$lib/FileHistory.svelte";
  import BlameView from "$lib/BlameView.svelte";
  import BranchPicker from "$lib/BranchPicker.svelte";
  import Settings from "$lib/Settings.svelte";
  import UpdateBanner from "$lib/UpdateBanner.svelte";
  import StashView from "$lib/StashView.svelte";
  import TagView from "$lib/TagView.svelte";
  import RemoteManager from "$lib/RemoteManager.svelte";
  import CleanDialog from "$lib/CleanDialog.svelte";
  import Toast from "$lib/Toast.svelte";
  import type {
    AppearanceSettings,
    BranchDiff,
    CompareResult,
    ConflictState,
    FileDiff,
    FileEntry,
    Hunk,
    LogEntry,
    PrecommitReport,
    PrecommitWarning,
    RepoStatus,
    RepoView,
    ToastKind,
    UndoAction,
    PushOutcome,
  } from "$lib/gitTypes";
  import {
    COMMIT_PUSH_KEY,
    INTEGRATION_LABEL,
    pushMsg,
    repoLabel,
    sameDiff,
    SUB_STATE_LABEL,
  } from "$lib/repoView";
  import {
    isInitialized,
    loadWorkspace,
    updateTarget,
    type Project,
    type UpdateTarget,
  } from "$lib/workspace";
  import "../lib/themes.css";

  onMount(watchGlassRegions);
  onMount(installCyberEffects);

  // 启动时加载外观设置
  onMount(async () => {
    try {
      commitThenPush = localStorage.getItem(COMMIT_PUSH_KEY) === "1";
    } catch {
      // localStorage 不可用:用默认值
    }
    clStore = loadCLStore();
    clLoaded = true;
    try {
      const s = await invoke<AppearanceSettings>("get_settings");
      applyAppearance(s);
    } catch {
      // 使用默认外观
    }
    // AI 提交助手:读取启用状态和 API Key 配置
    try {
      const s = await invoke<{
        ai_enabled: boolean;
        ai_configured: boolean;
      }>("get_settings");
      aiEnabled = !!s.ai_enabled;
      aiConfigured = aiEnabled && s.ai_configured;
    } catch (e) {
      aiEnabled = false;
      aiConfigured = false;
      error = `读取 AI 设置失败:${String(e)}`;
    }
  });

  // ── 赛博 Logo 微故障（刷新触发，150ms 后自动消失）──
  let logoGlitch = $state(false);
  let logoGlitchTimer: ReturnType<typeof setTimeout> | null = null;
  function pulseLogo() {
    logoGlitch = true;
    if (logoGlitchTimer) clearTimeout(logoGlitchTimer);
    logoGlitchTimer = setTimeout(() => {
      logoGlitch = false;
      logoGlitchTimer = null;
    }, 160);
  }

  // ── 可拖拽分栏宽度（持久化到 localStorage，双击复位）──
  const CHANGES_SPLIT_KEY = "gitsail.split.changes.width";
  const CHANGES_SPLIT_MIN = 200;
  const CHANGES_SPLIT_MAX = 640;
  let fileListWidth = $state<number | null>(
    readStoredWidth(CHANGES_SPLIT_KEY, CHANGES_SPLIT_MIN, CHANGES_SPLIT_MAX),
  );
  function changesSplitMax(el: HTMLElement): number {
    return Math.max(
      CHANGES_SPLIT_MIN + 60,
      Math.min(CHANGES_SPLIT_MAX, el.clientWidth - 300),
    );
  }
  function startChangesResize(e: PointerEvent) {
    const handle = e.currentTarget as HTMLElement;
    const split = handle.parentElement;
    const list = split?.querySelector<HTMLElement>(".file-list");
    if (!split || !list) return;
    beginSplitResize({
      event: e,
      startWidth: list.getBoundingClientRect().width,
      min: CHANGES_SPLIT_MIN,
      max: () => changesSplitMax(split),
      onResize: (w) => (fileListWidth = w),
      onEnd: (w) => {
        fileListWidth = w;
        storeWidth(CHANGES_SPLIT_KEY, w);
      },
    });
  }
  function resetChangesWidth() {
    fileListWidth = null;
    clearStoredWidth(CHANGES_SPLIT_KEY);
  }
  function nudgeChangesWidth(delta: number) {
    const handle = document.querySelector<HTMLElement>(
      ".split-handle[data-split='changes']",
    );
    const split = handle?.parentElement;
    const list = split?.querySelector<HTMLElement>(".file-list");
    if (!split || !list) return;
    const base = fileListWidth ?? list.getBoundingClientRect().width;
    const next = clampSplitWidth(
      base + delta,
      CHANGES_SPLIT_MIN,
      changesSplitMax(split),
    );
    fileListWidth = next;
    storeWidth(CHANGES_SPLIT_KEY, next);
  }

  // ── 状态 ──
  let project = $state<Project | null>(null);
  let workspace = $derived(!!project?.roots.length);
  // 单仓操作用明确选中的根目录。工作区父目录只用于展示、发现和最近打开。
  let path = $state("");
  let repos = $state<RepoView[]>([]);
  let initializedRepos = $derived(repos.filter(isInitialized));
  let activeRepo = $derived(
    initializedRepos.find((repo) => repo.path === path),
  );
  let submodules = $derived(repos.filter((repo) => repo.parentPath));
  let workspaceRoots = $derived(
    workspace
      ? initializedRepos.map((repo) => ({ name: repo.label, path: repo.path }))
      : [],
  );
  let workspaceWarnings = $state<string[]>([]);
  let selectedRepoPath = $state<string | null>(null); // 当前选中文件所属仓库
  let selectedFilePath = $state<string | null>(null); // 选中文件路径(列表高亮 + 懒加载键)
  let selectedFile = $state<FileDiff | null>(null); // 懒加载的完整 diff
  let diffLoading = $state(false);
  let diffRequest = 0;
  let activeList = $state<"unstaged" | "staged">("unstaged");
  let loading = $state(false);
  let error = $state("");
  let tab = $state<"changes" | "history">("changes");
  let historyView: ReturnType<typeof HistoryView> | undefined = $state();
  let showProjectPicker = $state(false);
  let showUpdate = $state(false); // 更新弹层
  // 更新弹层入参:子仓列表 / 标题 / 是否仅子仓(跳过主仓库整合)。
  let updateSubmodules = $state<UpdateTarget[]>([]);
  let updateTitle = $state("全部更新");
  let updateSubsOnly = $state(false);
  // 「更新后推送」:推送被拒(远端领先)时,按全局策略更新该仓并在成功后自动推送。
  let pushAfterSuccess = $state(false);
  let pushTargetPath = $state("");
  // 「全部推送」队列:被拒的仓逐个「更新后推送」,队首为当前正在处理的仓。
  let pushQueue = $state<RepoView[]>([]);
  let pushDialogRepo = $state<RepoView | null>(null); // Push 对话框目标仓(null=关闭)

  // 检查有警告时挂起 doCommit/doAmend,等用户在对话框里决策(resolve)。
  let precommitState = $state<{
    warnings: PrecommitWarning[];
    resolve: (proceed: boolean) => void;
  } | null>(null);

  let toastSeq = 0;
  let toast = $state<{
    id: number;
    message: string;
    kind: ToastKind;
    duration: number;
    closable?: boolean;
    action?: { label: string; onAction: () => void };
  } | null>(null);

  function showToast(message: string, kind: ToastKind, duration = 3500) {
    toast = { id: ++toastSeq, message, kind, duration };
  }

  function closeToast() {
    toast = null;
  }

  // ── 危险操作统一撤销(见 docs/undo-design.md) ──
  // 凭据由后端操作返回、仅存内存、单次有效;新 toast 顶掉旧的即失去入口(reflog 兜底)。
  function showUndoToast(repoPath: string, message: string, action: unknown) {
    toast = {
      id: ++toastSeq,
      message,
      kind: "success",
      duration: 8000,
      action: {
        label: "撤销",
        onAction: () => void performUndo(repoPath, action as UndoAction),
      },
    };
  }

  async function performUndo(repoPath: string, action: UndoAction) {
    closeToast();
    // 硬重置的撤销会覆盖工作区:重置后工作区应是干净的,有改动=期间新产生,先确认。
    // (soft/mixed 撤销不动工作区;discard 撤销靠 stash apply 冲突自然拒绝,无需前置守卫)
    if (action.kind === "ResetTo" && action.mode === "Hard") {
      try {
        const s = await invoke<RepoStatus>("repo_status", { path: repoPath });
        if (s.files.length > 0) {
          const ok = await ask(
            "撤销将把工作区恢复到重置前状态,当前未提交的新改动会被覆盖。继续?",
            { title: "撤销硬重置", kind: "warning" },
          );
          if (!ok) return;
        }
      } catch {
        // status 读取失败不拦截,交给 undo 本身报错
      }
    }
    try {
      await invoke("repo_undo", { path: repoPath, action });
      showToast("已撤销", "success");
      await refresh();
    } catch (e) {
      showToast(`撤销失败:${String(e)}`, "error", 6000);
    }
  }
  // 文件查看器目标(null=关闭):整文件 + 相对 HEAD 的行内变更标记。
  let fileViewer = $state<{ repoPath: string; filePath: string } | null>(null);
  function openFileViewer(repoPath: string, filePath: string) {
    fileViewer = { repoPath, filePath };
  }
  let showFileHistory = $state(false); // 文件历史弹窗
  let fileHistoryPath = $state(""); // 文件历史查看的文件路径
  let fileHistoryRepoPath = $state(""); // 该文件所属仓库(主仓或子仓),History 子仓提交用
  let showBlame = $state(false); // blame 弹窗
  let blamePath = $state(""); // blame 查看的文件路径
  let blameRepoPath = $state(""); // 该文件所属仓库(主仓或子仓)
  let branchPickerRepo = $state<string | null>(null); // 哪个仓库的分支选择面板打开(null=关闭)
  let showSettings = $state(false); // 全局设置弹层
  let showStash = $state(false); // Stash 储藏管理弹层
  let showTags = $state(false); // Tag 管理弹层
  let showRemotes = $state(false); // 远程仓库管理弹层
  let showClean = $state(false); // 清理未跟踪文件弹层
  let showMore = $state(false); // 顶栏「⋯ 更多」下拉(收纳次要操作,给顶栏减负)
  // ── 冲突态(主界面发现与重入):每次 reload 探测主仓库 ──
  let conflictState = $state<ConflictState | null>(null);
  let inConflict = $derived(conflictState && hasPendingConflict(conflictState));
  // 有冲突的仓库(主仓在前):子仓库的冲突只能从各自 status 发现,
  // 顶层 conflictState 只探测主仓库。
  let conflictedRepos = $derived(repos.filter((r) => r.conflicted.length > 0));
  let totalConflicted = $derived(
    conflictedRepos.reduce((n, r) => n + r.conflicted.length, 0),
  );
  // 子仓库需要处理:有冲突文件,或冲突已解完但整合还没收尾(此时 conflicted 为空,
  // 只看它这个子仓会从界面上彻底消失,而整合仍停在半路)。
  let pendingSubs = $derived(
    repos.filter(
      (r) => !r.isMain && (r.conflicted.length > 0 || r.integration !== "None"),
    ),
  );
  // 为指定仓库打开独立冲突解决窗口(可调整大小/全屏)。
  async function openConflictResolutionFor(
    repoPath: string,
    initialFile?: string,
  ) {
    try {
      await invoke("open_conflict_window", { path: repoPath, initialFile });
    } catch (e) {
      error = String(e);
    }
  }
  // 从主界面 banner / 冲突文件进入(主仓库)。
  function openConflictResolution(initialFile?: string) {
    return openConflictResolutionFor(path, initialFile);
  }

  // 从 banner 放弃(整合 → 回到整合前;stash 还原 → reset 保留 stash)。
  async function abortFromBanner() {
    if (!conflictState) return;
    const stashRestore = conflictState.kind === "None";
    const msg = stashRestore
      ? "确定放弃还原？工作区回到整合后的状态,你的改动仍保留在 stash 里可重试。"
      : "确定放弃本次整合？工作区将回到整合前的状态。";
    if (!(await ask(msg, { title: "放弃", kind: "warning" }))) return;
    try {
      if (stashRestore) {
        await invoke("abort_stash_restore_cmd", { path });
      } else {
        await invoke("abort_update_cmd", {
          path,
          autostash: conflictState.autostash,
        });
      }
      await refresh();
      await emit("conflict-done", { path, action: "aborted" });
    } catch (e) {
      error = String(e);
    }
  }
  let branchDiff = $state<BranchDiff | null>(null); // 分支↔工作区差异弹层(Show Diff with Working Tree)
  let compareResult = $state<CompareResult | null>(null); // 分支↔当前提交对比弹层(Compare with Current)

  // ── 对比弹层:合并/变基快捷操作与提交详情预览 ──
  type BranchUpdateOutcome =
    | "AlreadyUpToDate"
    | "Resolved"
    | { FastForwarded: { commits: number } }
    | { Integrated: { commits: number; strategy: "Merge" | "Rebase" } }
    | { Conflicted: { files: string[] } }
    | { StashRestoreConflict: { files: string[] } }
    | { SubmoduleSyncFailed: { error: string } };
  let cmpActionBusy = $state(false);
  let cmpCommitSha = $state<string | null>(null);
  let cmpCommitMsg = $state("");
  let cmpCommitFiles = $state<FileDiff[]>([]);
  let cmpCommitLoading = $state(false);
  let cmpCommitError = $state("");
  let cmpCommitReq = 0;

  function closeCompareCommit() {
    cmpCommitReq++;
    cmpCommitSha = null;
    cmpCommitMsg = "";
    cmpCommitFiles = [];
    cmpCommitError = "";
    cmpCommitLoading = false;
  }

  async function selectCompareCommit(c: LogEntry) {
    if (!compareResult) return;
    const req = ++cmpCommitReq;
    cmpCommitSha = c.full_sha;
    cmpCommitLoading = true;
    cmpCommitError = "";
    cmpCommitMsg = "";
    cmpCommitFiles = [];
    const repoPath = compareResult.repoPath;
    try {
      const [msg, files] = await Promise.all([
        invoke<string>("repo_commit_message", {
          path: repoPath,
          sha: c.full_sha,
        }),
        invoke<FileDiff[]>("repo_commit_files", {
          path: repoPath,
          sha: c.full_sha,
        }),
      ]);
      if (req !== cmpCommitReq) return;
      cmpCommitMsg = msg;
      cmpCommitFiles = files;
    } catch (e) {
      if (req !== cmpCommitReq) return;
      cmpCommitError = String(e);
    } finally {
      if (req === cmpCommitReq) cmpCommitLoading = false;
    }
  }

  function compareOutcomeNotice(
    o: BranchUpdateOutcome,
    name: string,
    operation: "merge" | "rebase",
  ): { message: string; kind: "success" | "info" } {
    const variant = typeof o === "string" ? o : Object.keys(o)[0];
    const data = <T,>(key: string): T | undefined =>
      typeof o === "string"
        ? undefined
        : (o as unknown as Record<string, T>)[key];
    if (variant === "AlreadyUpToDate") {
      return {
        message: `已是最新，无需${operation === "merge" ? "合并" : "变基"}`,
        kind: "info",
      };
    }
    if (variant === "FastForwarded") {
      const d = data<{ commits: number }>("FastForwarded")!;
      return {
        message:
          operation === "merge"
            ? `已将 ${name} 合并到当前分支（快进 ${d.commits} 个提交）`
            : `已将当前分支变基到 ${name}（快进 ${d.commits} 个提交）`,
        kind: "success",
      };
    }
    if (variant === "Integrated") {
      const d = data<{ commits: number; strategy: "Merge" | "Rebase" }>(
        "Integrated",
      )!;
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
    return {
      message:
        operation === "merge"
          ? `已将 ${name} 合并到当前分支`
          : `已将当前分支变基到 ${name}`,
      kind: "success",
    };
  }

  async function compareIntegrate(operation: "merge" | "rebase") {
    const cmp = compareResult;
    if (!cmp || cmpActionBusy) return;
    cmpActionBusy = true;
    try {
      let ignoreWhitespace = true;
      try {
        const s = await invoke<{ ignore_whitespace: boolean }>("get_settings");
        ignoreWhitespace = s.ignore_whitespace;
      } catch {
        ignoreWhitespace = true;
      }
      const options = {
        strategy: operation === "merge" ? "Merge" : "Rebase",
        ignore_whitespace: ignoreWhitespace,
        recurse_submodules: false,
      };
      const r =
        operation === "merge"
          ? await invoke<BranchUpdateOutcome>("repo_merge_branch", {
              path: cmp.repoPath,
              branch: cmp.branchRef,
              options,
              noFf: false,
            })
          : await invoke<BranchUpdateOutcome>("repo_rebase_branch", {
              path: cmp.repoPath,
              branch: cmp.branchRef,
              options,
            });
      const variant = typeof r === "string" ? r : Object.keys(r)[0];
      const stillCurrent = compareResult === cmp;
      if (variant === "Conflicted" || variant === "StashRestoreConflict") {
        if (stillCurrent) {
          compareResult = null;
          closeCompareCommit();
          await openConflictResolutionFor(cmp.repoPath);
        } else {
          await refresh();
        }
        return;
      }
      if (variant === "SubmoduleSyncFailed") {
        const d = (r as { SubmoduleSyncFailed: { error: string } })
          .SubmoduleSyncFailed;
        showToast(
          `${operation === "merge" ? "合并" : "变基"}已完成，但子仓库同步失败：${d.error}`,
          "error",
          6000,
        );
        if (stillCurrent) {
          compareResult = null;
          closeCompareCommit();
        }
        await refresh();
        return;
      }
      const notice = compareOutcomeNotice(r, cmp.branch, operation);
      if (stillCurrent) {
        compareResult = null;
        closeCompareCommit();
      }
      showToast(notice.message, notice.kind);
      await refresh();
    } catch (e) {
      showToast(
        `${operation === "merge" ? "合并" : "变基"}失败:${String(e)}`,
        "error",
        6000,
      );
    } finally {
      cmpActionBusy = false;
    }
  }

  // 统一提交框(WebStorm 风格):一条提交信息应用于所有有暂存改动的仓库
  let commitMessage = $state("");
  // ── AI 提交助手:启用时按仓库分别持有 message(未启用 / amend 仍用上面的 commitMessage)──
  let commitMessages = $state<Record<string, string>>({});
  let aiEnabled = $state(false); // 是否启用了 AI(来自 settings)
  let aiConfigured = $state(false); // 启用且填了 Key
  let generating = $state(false); // 批量生成进行中
  let generatingRepo = $state<string | null>(null); // 当前正在生成的仓库(单/批量)
  let generatingIndex = $state(0); // 批量生成进度(1-based,用于"生成中 i/N"提示)
  let aiError = $state<Record<string, string>>({}); // per-repo 生成错误
  let amendMode = $state(false);
  let amendLabel = $derived(
    workspace ? "「" + (activeRepo?.label ?? "仓库不可用") + "」" : "主仓库",
  );
  let commitResult = $state("");
  // 提交后自动推送(记住上次选择,存 localStorage)。
  let commitThenPush = $state(false);
  function toggleCommitThenPush(on: boolean) {
    commitThenPush = on;
    try {
      localStorage.setItem(COMMIT_PUSH_KEY, on ? "1" : "0");
    } catch {
      // localStorage 不可用:仅本会话生效
    }
  }

  // ── Changelist(命名变更集):每仓库独立,分组未暂存文件,可按组提交。纯前端 localStorage ──
  let clStore = $state<ChangelistStore>({});
  // 新建/重命名变更集的内联输入:{repoPath, mode, id?, value}(null=未在编辑)。
  let clEditing = $state<{
    repoPath: string;
    mode: "new" | "rename";
    id?: string;
    value: string;
  } | null>(null);

  let clLoaded = $state(false);
  // 持久化(任一变更集状态变动即写回);加载完成前不写,避免用 {} 覆盖已存数据。
  $effect(() => {
    void clStore; // 建立对 clStore 重新赋值的依赖
    if (!clLoaded) return;
    saveCLStore(clStore);
  });

  // 把每个仓库当前未暂存文件同步进其变更集分配:新文件归活跃组、消失文件清理(幂等)。
  $effect(() => {
    for (const r of repos) {
      const cl = ensureRepoCL(clStore, r.path);
      syncCLFiles(
        cl,
        r.unstaged.map((f) => f.path),
      );
    }
  });

  // 仓库是否启用了变更集分组(有非默认分组才显示分组 UI,否则维持原扁平列表零打扰)。
  function clActive(repoPath: string): boolean {
    const r = clStore[repoPath];
    return !!r && r.lists.length > 1;
  }

  // 仓库的变更集分组(每组带其未暂存文件);仅返回有文件或非默认的组,避免空默认组占位。
  function clGroups(
    repo: RepoView,
  ): { list: Changelist; files: FileEntry[] }[] {
    const r = clStore[repo.path];
    if (!r) return [];
    return r.lists
      .map((list) => ({
        list,
        files: repo.unstaged.filter((f) => clOfFile(r, f.path) === list.id),
      }))
      .filter((g) => g.files.length > 0 || g.list.id !== CL_DEFAULT);
  }

  function clName(repoPath: string, id: string): string {
    return clStore[repoPath]?.lists.find((l) => l.id === id)?.name ?? "变更集";
  }

  // 新建变更集:打开内联输入。
  function startNewChangelist(repoPath: string) {
    clEditing = { repoPath, mode: "new", value: "" };
  }
  function startRenameChangelist(repoPath: string, id: string) {
    clEditing = {
      repoPath,
      mode: "rename",
      id,
      value: clName(repoPath, id),
    };
  }
  function confirmClEditing() {
    if (!clEditing) return;
    const name = clEditing.value.trim();
    if (!name) {
      clEditing = null;
      return;
    }
    const r = ensureRepoCL(clStore, clEditing.repoPath);
    if (clEditing.mode === "new") {
      const id = newCLId();
      r.lists.push({ id, name });
      r.activeId = id; // 新建即设为活跃,后续新改动归入它
    } else if (clEditing.id) {
      const l = r.lists.find((x) => x.id === clEditing!.id);
      if (l) l.name = name;
    }
    clEditing = null;
  }

  function setActiveChangelist(repoPath: string, id: string) {
    const r = ensureRepoCL(clStore, repoPath);
    r.activeId = id;
  }

  // 删除变更集:其文件移回默认组(不丢改动),活跃组若被删则回默认。
  async function deleteChangelist(repoPath: string, id: string) {
    if (id === CL_DEFAULT) return;
    const r = clStore[repoPath];
    if (!r) return;
    if (
      !(await ask(`删除变更集「${clName(repoPath, id)}」？其文件移回默认组。`, {
        title: "删除变更集",
      }))
    )
      return;
    for (const p of Object.keys(r.assign)) {
      if (r.assign[p] === id) r.assign[p] = CL_DEFAULT;
    }
    r.lists = r.lists.filter((l) => l.id !== id);
    if (r.activeId === id) r.activeId = CL_DEFAULT;
  }

  function moveFileToChangelist(
    repoPath: string,
    filePath: string,
    id: string,
  ) {
    const r = ensureRepoCL(clStore, repoPath);
    r.assign[filePath] = id;
  }

  // 提交单个变更集:只提交该组文件(工作区内容,经 commit_paths 隔离其它已暂存改动)。
  async function commitChangelist(repo: RepoView, files: FileEntry[]) {
    const message = commitMessage.trim();
    if (operating || amendMode || !message || files.length === 0) return;
    operating = true;
    error = "";
    commitResult = "";
    try {
      await invoke<string>("repo_commit_paths", {
        path: repo.path,
        message,
        paths: files.map((f) => f.path),
      });
      commitMessage = "";
      commitResult = `已提交变更集（${files.length} 个文件）`;
      await refresh();
      if (commitThenPush) await pushAfterCommit([repo]);
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }
  let totalUnstaged = $derived(
    repos.reduce((n, r) => n + r.unstaged.length, 0),
  );
  let hasChangelistFiles = $derived(
    repos.some((r) => r.unstaged.length > 0 && clActive(r.path)),
  );
  let stagedRepos = $derived(repos.filter((r) => r.staged.length > 0));
  let totalStaged = $derived(
    stagedRepos.reduce((n, r) => n + r.staged.length, 0),
  );
  let commitSummary = $derived(
    stagedRepos.map((r) => `${r.label} (${r.staged.length})`).join(" · "),
  );

  // ── 文件监视:后端 debounce 500ms 后 emit "repo-changed",前端再接一次 debounce 防抖 ──
  let repoChangedUnlisten: UnlistenFn | undefined = $state();
  let refreshTimer: ReturnType<typeof setTimeout> | null = null;

  // 更新进行中:git 大量改 .git/工作区会狂触发 watcher,此时自动刷新只会
  // 读到中间态并反复全量 reload 阻塞主线程(卡顿源),跳过;更新完成会主动刷新。
  function scheduleRefresh() {
    if (showUpdate) return;
    if (refreshTimer) clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      refreshTimer = null;
      if (project && !loading && !showUpdate) void refresh();
    }, 300);
  }

  let conflictDoneUnlisten: UnlistenFn | undefined = $state();
  let focusUnlisten: UnlistenFn | undefined = $state();
  $effect(() => {
    const init = async () => {
      repoChangedUnlisten = await listen("repo-changed", scheduleRefresh);
      // 窗口重获焦点 → 刷新一次:watcher 对深层工作区文件的覆盖有限(Windows 非递归;
      // 噪声目录被过滤),切出去改代码再切回来的主场景由 focus 刷新兜底(对标 WebStorm)。
      focusUnlisten = await getCurrentWindow().onFocusChanged(
        ({ payload: focused }) => {
          if (focused) scheduleRefresh();
        },
      );
      // 独立冲突窗口解决/放弃后:更新流程中交给 UpdateView 续跑,否则刷新主界面。
      conflictDoneUnlisten = await listen("conflict-done", () => {
        if (!showUpdate && project) void refresh();
      });
    };
    init();
    return () => {
      repoChangedUnlisten?.();
      focusUnlisten?.();
      conflictDoneUnlisten?.();
      if (refreshTimer) clearTimeout(refreshTimer);
    };
  });

  // 先取完整快照再切换,打开失败时原项目仍可用。
  async function readProject(next: Project) {
    const [result, conflictState] = await Promise.all([
      loadWorkspace(next),
      next.roots.length
        ? null
        : invoke<ConflictState>("repo_conflict_state", {
            path: next.path,
          }).catch(() => null),
    ]);
    return { ...result, conflictState };
  }

  function applySnapshot(snapshot: Awaited<ReturnType<typeof readProject>>) {
    repos = snapshot.repos;
    conflictState = snapshot.conflictState;
    workspaceWarnings = [...(project?.warnings ?? []), ...snapshot.warnings];
  }

  // ── 数据加载 ──
  function toggleProjectPicker() {
    showProjectPicker = !showProjectPicker;
  }

  let loadVersion = 0;
  async function openProject(projectPath: string) {
    const version = ++loadVersion;
    loading = true;
    try {
      await invoke("check_git");
      const next = await invoke<Project>("discover_project", {
        path: projectPath,
      });
      const snapshot = await readProject(next);
      if (version !== loadVersion) return;
      if (!snapshot.repos.length) throw new Error(snapshot.warnings.join("\n"));
      project = next;
      applySnapshot(snapshot);
      path = repos[0].path;
      error = "";
      clearFileSelection();
      amendMode = false;
      commitMessage = "";
      commitMessages = {};
      aiError = {};
      commitResult = "";
      showProjectPicker = false;
      const paths = next.roots.length
        ? next.roots.map((root) => root.path)
        : [next.path];
      await invoke("start_watch", { paths }).catch((e) =>
        showToast("文件监听启动失败：" + e, "error"),
      );
      await invoke("add_recent_project", { path: next.path }).catch((e) =>
        showToast("保存最近项目失败：" + e, "error"),
      );
    } finally {
      if (version === loadVersion) loading = false;
    }
  }

  // 启动时自动加载上次项目
  $effect(() => {
    const initLoad = async () => {
      try {
        const lastProject = await invoke<string | null>("get_last_project");
        if (lastProject && !loadVersion) {
          await openProject(lastProject);
        }
      } catch (e) {
        error = "无法加载上次项目：" + String(e);
      }
    };
    initLoad();
  });

  async function refresh() {
    if (!project || loading) return;
    const version = ++loadVersion;
    try {
      const snapshot = await readProject(project);
      if (version !== loadVersion) return;
      applySnapshot(snapshot);
      historyView?.refreshHistory();
      await reconcileSelection();
    } catch (e) {
      if (version === loadVersion) error = String(e);
    }
  }

  // 刷新后保持原选中文件并重新懒加载其 diff;若它已消失则清空选中。
  // keepStale:重载同一文件,保留旧 diff 不闪占位符,行选择由 loadDiff 按内容是否变决定。
  async function reconcileSelection() {
    if (selectedRepoPath && selectedFilePath) {
      const repo = repos.find((r) => r.path === selectedRepoPath);
      if (repo) {
        // 部分暂存时同一文件会出现在两边。仅在原列表已无此文件时切换。
        if (repo[activeList].some((f) => f.path === selectedFilePath)) {
          await loadDiff(selectedRepoPath, selectedFilePath, activeList, true);
          return;
        }
        const other = activeList === "staged" ? "unstaged" : "staged";
        if (repo[other].some((f) => f.path === selectedFilePath)) {
          activeList = other;
          selectedLines = new Map();
          await loadDiff(selectedRepoPath, selectedFilePath, other);
          return;
        }
      }
    }
    clearFileSelection();
  }

  function selectRoot(repoPath: string) {
    if (!workspace || path === repoPath || amendMode || operating) return;
    path = repoPath;
    clearFileSelection();
  }

  function clearFileSelection() {
    diffRequest++;
    selectedRepoPath = null;
    selectedFilePath = null;
    selectedFile = null;
    selectedLines = new Map();
    diffLoading = false;
  }

  async function selectFile(
    repoPath: string,
    entry: FileEntry,
    list: "unstaged" | "staged",
  ) {
    selectRoot(repoPath);
    selectedRepoPath = repoPath;
    selectedFilePath = entry.path;
    activeList = list;
    selectedLines = new Map();
    await loadDiff(repoPath, entry.path, list);
  }

  // 懒加载选中文件的完整 diff(列表只有路径/状态,内容点开才拉)。
  // keepStale:重载当前已选中文件时(刷新/操作后)保留旧 diff,不闪"加载中"占位符,
  // 拿到新内容再原地替换;且仅当内容真变了(stage 致 hunk 重编号/外部改动)才清行选择,
  // 没变则保留——避免偶发刷新打扰用户正在进行的行级勾选。
  async function loadDiff(
    repoPath: string,
    filePath: string,
    list: "unstaged" | "staged",
    keepStale = false,
  ) {
    const request = ++diffRequest;
    const prev = keepStale ? selectedFile : null;
    if (!keepStale) diffLoading = true;
    try {
      const cmd =
        list === "unstaged"
          ? "repo_file_unstaged_diff"
          : "repo_file_staged_diff";
      const next = await invoke<FileDiff | null>(cmd, {
        path: repoPath,
        file: filePath,
      });
      if (request !== diffRequest) return;
      selectedFile = next;
      if (keepStale && !sameDiff(prev, next)) selectedLines = new Map();
    } catch (e) {
      if (request !== diffRequest) return;
      error = String(e);
      selectedFile = null;
      selectedLines = new Map();
    } finally {
      if (request === diffRequest) diffLoading = false;
    }
  }

  function isActive(repo: RepoView, list: "unstaged" | "staged"): boolean {
    return selectedRepoPath === repo.path && activeList === list;
  }
  // FileTree 的 selectedPath:仅当该仓库该列表正被选中时高亮。
  function selKey(repo: RepoView, list: "unstaged" | "staged"): string | null {
    return isActive(repo, list) ? selectedFilePath : null;
  }

  // ── 行选择 ──
  let selectedLines = $state<Map<number, Set<number>>>(new Map());

  function toggleLine(hunkIdx: number, lineIdx: number) {
    let set = selectedLines.get(hunkIdx);
    if (!set) {
      set = new Set();
      selectedLines.set(hunkIdx, set);
    }
    set = new Set(set); // 触发响应
    if (set.has(lineIdx)) {
      set.delete(lineIdx);
    } else {
      set.add(lineIdx);
    }
    if (set.size === 0) {
      selectedLines.delete(hunkIdx);
    } else {
      selectedLines.set(hunkIdx, set);
    }
    selectedLines = new Map(selectedLines);
  }

  function selectedCount(hunkIdx: number): number {
    return selectedLines.get(hunkIdx)?.size ?? 0;
  }

  function isLineSelected(hunkIdx: number, lineIdx: number): boolean {
    return selectedLines.get(hunkIdx)?.has(lineIdx) ?? false;
  }

  // ── 文件操作(均按 repoPath 定向到对应仓库) ──
  let operating = $state(false);

  async function stagePaths(repoPath: string, paths: string[]) {
    if (paths.length === 0) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_stage", { path: repoPath, files: paths });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function unstagePaths(repoPath: string, paths: string[]) {
    if (paths.length === 0) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_unstage", { path: repoPath, files: paths });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function stageAll(repoPath: string) {
    operating = true;
    error = "";
    try {
      await invoke("repo_stage_all", { path: repoPath });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function unstageAll(repoPath: string) {
    operating = true;
    error = "";
    try {
      await invoke("repo_unstage_all", { path: repoPath });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function discardPaths(repoPath: string, paths: string[]) {
    if (operating || paths.length === 0) return;
    const msg =
      paths.length === 1
        ? `确定丢弃 ${paths[0]} 的改动?（stash 保存可找回）`
        : `确定丢弃这 ${paths.length} 个文件的改动?（stash 保存可找回）`;
    operating = true;
    try {
      if (!(await ask(msg, { title: "丢弃改动", kind: "warning" }))) return;
      error = "";
      const undo = await invoke("repo_discard", {
        path: repoPath,
        files: paths,
      });
      await refresh();
      if (undo) {
        const label = paths.length === 1 ? paths[0] : `${paths.length} 个文件`;
        showUndoToast(repoPath, `已丢弃 ${label} 的改动`, undo);
      }
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  // 异步预填期间可能已取消、重新进入 amend 或手动修改了信息。
  let amendRequest = 0;
  let draftBeforeAmend = "";
  async function toggleAmend(checked: boolean) {
    const request = ++amendRequest;
    amendMode = checked;
    if (checked) {
      const target = path;
      draftBeforeAmend = commitMessage;
      commitMessage = "";
      try {
        const message = await invoke<string>("repo_commit_message", {
          path: target,
          sha: "HEAD",
        });
        if (
          request === amendRequest &&
          amendMode &&
          path === target &&
          !commitMessage
        )
          commitMessage = message;
      } catch (e) {
        if (request !== amendRequest || !amendMode || path !== target) return;
        error = String(e);
        amendMode = false;
        commitMessage = draftBeforeAmend;
      }
    } else {
      commitMessage = draftBeforeAmend;
    }
  }

  async function doAmend() {
    if (operating || !amendMode || !activeRepo || !commitMessage.trim()) return;
    const target = path;
    operating = true;
    error = "";
    commitResult = "";
    const message = commitMessage;
    try {
      if (!(await runPrecommitCheck([target])) || target !== path) return;
      await invoke<string>("repo_commit", {
        path: target,
        message,
        amend: true,
      });
      commitMessage = draftBeforeAmend;
      amendMode = false;
      commitResult = "已修改" + amendLabel + "上次提交";
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  // 未配置时引导去设置(用 plugin-dialog,不用原生 confirm)。
  async function ensureAiConfigured(): Promise<boolean> {
    if (aiConfigured) return true;
    const ok = await ask(
      "请先在「设置 → AI 提交助手」中填写 API Key 并启用。是否现在打开设置?",
      {
        title: "未配置 AI 提交助手",
        okLabel: "打开设置",
        cancelLabel: "取消",
      },
    );
    if (ok) showSettings = true;
    return false;
  }

  // 为单个仓库生成提交信息,结果填入 commitMessages(可编辑,不自动提交)。
  async function generateForRepo(r: { path: string }) {
    if (!(await ensureAiConfigured())) return;
    generatingRepo = r.path;
    try {
      const msg = await invoke<string>("ai_generate_commit_message", {
        path: r.path,
      });
      commitMessages[r.path] = msg;
      delete aiError[r.path];
    } catch (e) {
      aiError[r.path] = String(e);
    } finally {
      generatingRepo = null;
    }
  }

  // 顺序为所有暂存仓库生成(避免触发 API 限流),逐个填入。
  async function generateAll() {
    if (!(await ensureAiConfigured())) return;
    generating = true;
    try {
      for (let i = 0; i < stagedRepos.length; i++) {
        const r = stagedRepos[i];
        generatingIndex = i + 1;
        generatingRepo = r.path;
        try {
          const msg = await invoke<string>("ai_generate_commit_message", {
            path: r.path,
          });
          commitMessages[r.path] = msg;
          delete aiError[r.path];
        } catch (e) {
          aiError[r.path] = String(e);
        }
      }
      generatingRepo = null;
      generatingIndex = 0;
    } finally {
      generating = false;
    }
  }

  // 提交前检查(对标 WebStorm commit checks):汇总各仓警告,有则弹框等用户决策。
  // 单仓检查失败不阻塞提交(降级:照常提交);返回 true=继续,false=取消。
  async function runPrecommitCheck(paths: string[]): Promise<boolean> {
    const all: PrecommitWarning[] = [];
    for (const p of paths) {
      try {
        const rep = await invoke<PrecommitReport>("repo_precommit_check", {
          path: p,
        });
        all.push(...rep.warnings);
      } catch {
        // 检查失败不阻塞提交(降级:照常提交)。
      }
    }
    if (all.length === 0) return true;
    return new Promise<boolean>((resolve) => {
      precommitState = { warnings: all, resolve };
    });
  }

  // 固定本次提交的仓库和消息。先提交深层子模块,再提交父仓。
  async function doCommit() {
    if (operating || amendMode || !totalStaged) return;
    const targets = stagedRepos
      .map((repo) => ({
        repo,
        message: aiEnabled ? (commitMessages[repo.path] ?? "") : commitMessage,
      }))
      .filter(({ message }) => message.trim())
      .sort((a, b) => b.repo.depth - a.repo.depth);
    if (!targets.length) {
      commitResult = "没有可提交的信息(请先填写或生成提交信息)";
      return;
    }
    operating = true;
    error = "";
    commitResult = "";
    const committed: RepoView[] = [];
    try {
      if (!(await runPrecommitCheck(targets.map(({ repo }) => repo.path))))
        return;
      for (const { repo, message } of targets) {
        try {
          await invoke<string>("repo_commit", {
            path: repo.path,
            message,
            amend: false,
          });
        } catch (e) {
          error = repo.label + " 提交失败：" + String(e);
          break;
        }
        committed.push(repo);
        if (aiEnabled) {
          delete commitMessages[repo.path];
          delete aiError[repo.path];
        }
      }
      const completed = committed.length === targets.length;
      if (completed && !aiEnabled) commitMessage = "";
      if (committed.length)
        commitResult = "已提交 " + committed.length + " 个仓库";
      await refresh();
      if (completed && commitThenPush) await pushAfterCommit(committed);
    } finally {
      operating = false;
    }
  }

  // 提交后推送:逐个推送刚提交的仓库,结果汇总到底部 toast(不阻塞、不吞错)。
  // 远端领先(NonFastForward)只如实提示,不自动开「更新后推送」流程(那走独立推送按钮)。
  async function pushAfterCommit(targets: RepoView[]) {
    const lines: string[] = [];
    for (const r of targets) {
      try {
        const out = await invoke<PushOutcome>("repo_push", { path: r.path });
        lines.push(`${r.label}：${pushMsg(out)}`);
      } catch (e) {
        lines.push(`${r.label}：推送失败 ${String(e)}`);
      }
    }
    const failed = lines.some((l) => l.includes("失败"));
    showToast(
      "推送完成:\n" + lines.join("\n"),
      failed ? "error" : "success",
      failed ? 6000 : 5000,
    );
    await refresh();
  }

  // ── 子仓库管理(在主仓库执行 git submodule ...) ──
  // 同步子仓库 URL 配置(git submodule sync)。
  async function syncSubmodule(repo: RepoView) {
    if (!repo.parentPath || !repo.subRelPath) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_submodule_sync", {
        path: repo.parentPath,
        subPath: repo.subRelPath,
      });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  // ── 远程操作 ──
  // 单仓项目先走主仓整合。工作区和行内操作按清单依次处理,父仓排在子模块前。
  async function openUpdate(
    targets: RepoView[],
    title: string,
    includeMain = false,
  ) {
    if (operating || showUpdate) return;
    updateSubmodules = targets.filter(
      (repo) => repo.subStatus !== "Unavailable",
    );
    if (!includeMain && !updateSubmodules.length) return;
    updateTitle = title;
    updateSubsOnly = !includeMain;
    error = "";
    await triggerUpdate(path);
  }

  function openUpdateAll() {
    return openUpdate(workspace ? repos : submodules, "全部更新", !workspace);
  }

  function openUpdateRepo(repo: RepoView) {
    return repo.isMain
      ? openUpdate([], "更新主仓库", true)
      : openUpdate([repo], "更新 · " + repo.label);
  }

  // 统一更新入口:读 silent_update 设置,开启则后台静默执行,否则弹 UpdateView。
  // updateSubmodules / updateTitle / updateSubsOnly 已由调用方设置好。
  async function triggerUpdate(targetPath: string) {
    operating = true;
    try {
      const s = await invoke<{ silent_update: boolean }>("get_settings");
      if (s.silent_update) {
        void silentUpdateRun({
          path: targetPath,
          submodules: updateSubmodules,
          subsOnly: updateSubsOnly,
          title: updateTitle,
        });
        return;
      }
    } catch {
      // 读设置失败:退回到弹窗模式
    }
    operating = false;
    showUpdate = true;
  }

  // 静默更新:后台执行,不弹 UpdateView。成功 toast 提示;失败 toast 报错;
  // 冲突时弹 UpdateView,根据目标仓库的冲突状态续跑。
  async function silentUpdateRun(opts: {
    path: string;
    submodules: UpdateTarget[];
    subsOnly: boolean;
    title: string;
  }) {
    operating = true;
    let cancelled = false;
    let activeOpId = "";
    const progressToastId = ++toastSeq;

    function cancelSilentUpdate() {
      if (cancelled) return;
      cancelled = true;
      toast = {
        id: progressToastId,
        message: `正在取消${opts.title}…`,
        kind: "info",
        duration: 0,
        closable: false,
      };
      if (activeOpId) void invoke("cancel_op", { opId: activeOpId });
    }

    function showProgress(message: string) {
      if (cancelled) return;
      toast = {
        id: progressToastId,
        message,
        kind: "info",
        duration: 0,
        closable: false,
        action: { label: "取消", onAction: cancelSilentUpdate },
      };
    }

    showProgress(opts.title + "…");
    let strategy: "Merge" | "Rebase" = "Merge";
    let ignoreWhitespace = true;
    try {
      const s = await invoke<{
        update_strategy: "Merge" | "Rebase";
        ignore_whitespace: boolean;
      }>("get_settings");
      strategy = s.update_strategy;
      ignoreWhitespace = s.ignore_whitespace;
    } catch {
      // 读设置失败用默认值
    }
    const options = {
      strategy,
      ignore_whitespace: ignoreWhitespace,
      recurse_submodules: false,
    };

    const lines: string[] = [];
    let hasWarn = false;

    try {
      // 主仓更新(仅子仓模式跳过)。
      if (!opts.subsOnly && !cancelled) {
        activeOpId = crypto.randomUUID();
        let outcome:
          | "AlreadyUpToDate"
          | "Resolved"
          | { FastForwarded: { commits: number } }
          | { Integrated: { commits: number; strategy: string } }
          | { Conflicted: { files: string[]; autostash: unknown } }
          | { StashRestoreConflict: { files: string[] } }
          | { SubmoduleSyncFailed: { error: string } };
        try {
          outcome = await invoke("execute_update", {
            path: opts.path,
            opId: activeOpId,
            options,
          });
        } catch (e) {
          if (cancelled && String(e) === "操作已取消") {
            showToast("已取消更新", "info", 2500);
            return;
          }
          throw e;
        } finally {
          activeOpId = "";
        }
        if (cancelled) {
          showToast("已取消更新", "info", 2500);
          return;
        }
        if (
          typeof outcome === "object" &&
          ("Conflicted" in outcome || "StashRestoreConflict" in outcome)
        ) {
          // 主仓冲突:弹 UpdateView 走冲突解决。
          closeToast();
          showUpdate = true;
          return;
        }
        const m = describeMainOutcome(outcome);
        if (m) {
          lines.push(m);
          if (m.startsWith("警告") || m.startsWith("冲突")) hasWarn = true;
        }
      }

      // 逐个更新子仓(同 UpdateView.processSubmodulesFrom 逻辑)。
      for (const [index, sub] of opts.submodules.entries()) {
        if (cancelled) break;
        const progressLabel =
          opts.submodules.length > 1
            ? `${opts.title} (${index + 1}/${opts.submodules.length} · ${sub.label})…`
            : `${opts.title}…`;
        showProgress(progressLabel);
        activeOpId = crypto.randomUUID();
        try {
          const r = await updateTarget(sub, options, activeOpId);
          if (cancelled) break;
          if (typeof r === "object" && !("Updated" in r)) {
            // 主仓及之前的目标已经处理完毕,弹窗从当前冲突仓开始续跑。
            updateSubmodules = opts.submodules.slice(index);
            updateSubsOnly = true;
            if (lines.length)
              showToast(lines.join("\n"), hasWarn ? "error" : "info", 6000);
            else closeToast();
            showUpdate = true;
            return;
          }
          const d = describeSubResult(r);
          lines.push(sub.label + "：" + d);
          if (d.includes("跳过")) hasWarn = true;
        } catch (e) {
          if (cancelled && String(e) === "操作已取消") break;
          lines.push(sub.label + "：更新失败 " + String(e));
          hasWarn = true;
        } finally {
          activeOpId = "";
        }
      }

      if (cancelled) {
        showToast(
          lines.length
            ? `已取消剩余更新（已完成 ${lines.length} 项）:\n` +
                lines.join("\n")
            : "已取消更新",
          "info",
          lines.length ? 5000 : 2500,
        );
        return;
      }

      showToast(
        (hasWarn ? "更新完成(有警告):\n" : "更新完成:\n") + lines.join("\n"),
        hasWarn ? "error" : "success",
        hasWarn ? 6000 : 3500,
      );
    } catch (e) {
      showToast(`${opts.title}失败:${String(e)}`, "error", 6000);
    } finally {
      operating = false;
      await refresh();
    }
  }

  // 把主仓 UpdateOutcome 映射为一行中文描述;null 表示无需展示(如已是最新可省略)。
  function describeMainOutcome(
    o:
      | string
      | { FastForwarded: { commits: number } }
      | { Integrated: { commits: number; strategy: string } }
      | { StashRestoreConflict: { files: string[] } }
      | { SubmoduleSyncFailed: { error: string } }
      | Record<string, unknown>,
  ): string | null {
    if (typeof o === "string") {
      if (o === "AlreadyUpToDate") return "主仓库已是最新";
      if (o === "Resolved") return "主仓库冲突已解决";
      return o;
    }
    if ("FastForwarded" in o) {
      const d = (o as { FastForwarded: { commits: number } }).FastForwarded;
      return `主仓库快进 ${d.commits} 个提交`;
    }
    if ("Integrated" in o) {
      const d = (o as { Integrated: { commits: number; strategy: string } })
        .Integrated;
      return `主仓库整合 ${d.commits} 个提交(${
        d.strategy === "Rebase" ? "变基" : "合并"
      })`;
    }
    if ("StashRestoreConflict" in o) {
      const d = (o as { StashRestoreConflict: { files: string[] } })
        .StashRestoreConflict;
      return `警告:stash 还原冲突,${d.files.length} 个文件需手动处理`;
    }
    if ("SubmoduleSyncFailed" in o) {
      const d = (o as { SubmoduleSyncFailed: { error: string } })
        .SubmoduleSyncFailed;
      return `警告:子仓库同步失败 - ${d.error}`;
    }
    return null;
  }

  // 把子仓 SubmoduleUpdate 映射为一行简短中文描述。
  function describeSubResult(
    r: string | { Updated: { commits: number } } | Record<string, unknown>,
  ): string {
    if (typeof r === "string") {
      switch (r) {
        case "Initialized":
          return "已初始化";
        case "UpToDate":
          return "已是最新";
        case "SyncedToRecorded":
          return "已同步到记录提交";
        case "SkippedDetached":
          return "跳过:游离 HEAD";
        case "SkippedNoUpstream":
          return "跳过:无上游分支";
        default:
          return r;
      }
    }
    if ("Updated" in r) {
      const d = (r as { Updated: { commits: number } }).Updated;
      return `已更新 ${d.commits} 个提交`;
    }
    if ("StashConflict" in r) {
      return "stash 还原冲突,需在该子仓手动处理";
    }
    return "未知结果";
  }

  // 推送单个仓库:打开 Push 对话框(待推预览 + force-with-lease + 进度),替代直接推。
  function openPushDialog(repo: RepoView) {
    pushDialogRepo = repo;
  }

  // 当前全局更新策略的中文名(合并/变基),用于确认文案。
  async function globalStrategyLabel(): Promise<string> {
    try {
      const s = await invoke<{ update_strategy: "Merge" | "Rebase" }>(
        "get_settings",
      );
      return s.update_strategy === "Rebase" ? "变基" : "合并";
    } catch {
      return "合并"; // 读设置失败:实际策略以 UpdateView 载入的全局设置为准
    }
  }

  // 打开 UpdateView 走「更新后推送」:按全局策略更新该仓,成功后自动推送。
  function openUpdateThenPush(repo: RepoView) {
    pushAfterSuccess = true;
    pushTargetPath = repo.path;
    updateSubmodules = [];
    updateTitle = `更新后推送 · ${repo.label}`;
    updateSubsOnly = false;
    showUpdate = true;
  }

  // 队列:从队首取下一个仓走「更新后推送」;队空则收尾关闭弹层。
  function advancePushQueue() {
    const next = pushQueue[0];
    if (!next) {
      showUpdate = false;
      pushAfterSuccess = false;
      return;
    }
    openUpdateThenPush(next);
  }

  // UpdateView 成功完成(含推送)→ 弹出队首,推进到下一个。
  function onPushQueueItemDone() {
    pushQueue = pushQueue.slice(1);
    advancePushQueue();
  }

  // 全部推送:遍历主仓库 + 各子仓库,各自 push,逐个汇总(无 upstream / 失败不中断)。
  // 被拒于"远端领先"的仓收集成队列,批量推送结束后逐个「更新后推送」。
  async function doPushAll() {
    if (operating || showUpdate || repos.length === 0) return;
    operating = true;
    try {
      await pushAllRepos();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function pushAllRepos() {
    error = "";
    // 预读静默设置:静默模式下 NonFastForward 仓由后台更新+推送,
    // 不生成"远端领先"中间行,顶部提示改由 toast 汇总最终结果。
    let silent = false;
    try {
      const s = await invoke<{ silent_update: boolean }>("get_settings");
      silent = s.silent_update;
    } catch {
      // 读设置失败:退回到确认 + 弹窗模式
    }
    const lines: string[] = [];
    const rejected: RepoView[] = [];
    for (const r of [...initializedRepos].sort((a, b) => b.depth - a.depth)) {
      try {
        const out = await invoke<PushOutcome>("repo_push", { path: r.path });
        if (out === "NonFastForward") {
          rejected.push(r);
          // 静默模式:该仓结果由后续更新+推送替代,不生成中间行。
          if (!silent) lines.push(`${r.label}：${pushMsg(out)}`);
        } else {
          lines.push(`${r.label}：${pushMsg(out)}`);
        }
      } catch (e) {
        lines.push(`${r.label}：推送失败 ${String(e)}`);
      }
    }
    await refresh();
    if (rejected.length === 0) {
      // 无远端领先:底部 toast 显示推送结果(失败→error,成功→success)。
      const failed = lines.some((l) => l.includes("失败"));
      showToast(
        "推送完成:\n" + lines.join("\n"),
        failed ? "error" : "success",
        failed ? 6000 : 5000,
      );
      return;
    }

    if (silent) {
      // 静默模式:中间结果不单独展示,由 toast 汇总更新后推送的完整结果。
      await silentUpdateThenPushBatch(rejected, lines);
      return;
    }

    // 非静默:toast 显示推送结果 + 一次确认 → 逐个「更新后推送」。
    showToast("推送结果:\n" + lines.join("\n"), "info", 8000);
    const strat = await globalStrategyLabel();
    const names = rejected.map((r) => r.label).join("、");
    if (
      await ask(
        `以下仓库远端领先:${names}\n按当前全局策略「${strat}」逐个更新后推送?`,
        { title: "更新后推送" },
      )
    ) {
      pushQueue = rejected;
      advancePushQueue();
    }
  }

  // 静默批量「更新后推送」:逐个仓后台更新+推送,结果汇总到 lines 并以 toast 展示。
  // 遇冲突弹 UpdateView(pushAfterSuccess=true,解决后自动推送)并停止批量,剩余仓需重试。
  async function silentUpdateThenPushBatch(
    rejected: RepoView[],
    lines: string[],
  ) {
    let cancelled = false;
    let activeOpId = "";
    const progressToastId = ++toastSeq;

    function cancelBatch() {
      if (cancelled) return;
      cancelled = true;
      toast = {
        id: progressToastId,
        message: "正在取消更新后推送…",
        kind: "info",
        duration: 0,
        closable: false,
      };
      if (activeOpId) void invoke("cancel_op", { opId: activeOpId });
    }

    function showProgress(message: string) {
      if (cancelled) return;
      toast = {
        id: progressToastId,
        message,
        kind: "info",
        duration: 0,
        closable: false,
        action: { label: "取消", onAction: cancelBatch },
      };
    }

    showProgress("正在更新后推送…");
    const resultLines: string[] = [];
    let conflictHit = false;
    for (const [index, repo] of rejected.entries()) {
      if (cancelled) break;
      showProgress(
        rejected.length > 1
          ? `正在更新后推送 (${index + 1}/${rejected.length} · ${repo.label})…`
          : "正在更新后推送…",
      );
      const opId = crypto.randomUUID();
      activeOpId = opId;
      let line: string | null;
      try {
        line = await silentUpdateThenPushOne(repo, opId, () => cancelled);
      } finally {
        activeOpId = "";
      }
      if (cancelled) break;
      if (line === null) {
        // 冲突:UpdateView 已弹出,停止批量(避免连环弹窗)。
        resultLines.push(`${repo.label}：冲突,已打开解决窗口`);
        conflictHit = true;
        break;
      }
      resultLines.push(`${repo.label}：${line}`);
    }
    closeToast();
    if (cancelled) {
      const all = lines.concat(resultLines);
      showToast(
        all.length
          ? "已取消剩余更新后推送:\n" + all.join("\n")
          : "已取消更新后推送",
        "info",
        all.length ? 5000 : 2500,
      );
    } else if (conflictHit) {
      // 冲突弹窗已开,部分结果以 toast 提示(解决后 UpdateView 有自己的结果汇总)。
      showToast(
        "部分推送结果:\n" + lines.concat(resultLines).join("\n"),
        "info",
        8000,
      );
    } else {
      const all = lines.concat(resultLines);
      const failed = all.some((l) => l.includes("失败"));
      showToast(
        "推送完成:\n" + all.join("\n"),
        failed ? "error" : "success",
        failed ? 6000 : 5000,
      );
    }
    await refresh();
  }

  // 静默「更新后推送」单仓:按全局策略更新,成功后推送,冲突弹 UpdateView。
  // 返回结果行;冲突返回 null(调用方应停止批量)。
  async function silentUpdateThenPushOne(
    repo: RepoView,
    opId: string,
    isCancelled: () => boolean,
  ): Promise<string | null> {
    let strategy: "Merge" | "Rebase" = "Merge";
    let ignoreWhitespace = true;
    try {
      const s = await invoke<{
        update_strategy: "Merge" | "Rebase";
        ignore_whitespace: boolean;
      }>("get_settings");
      strategy = s.update_strategy;
      ignoreWhitespace = s.ignore_whitespace;
    } catch {
      // 读设置失败用默认值
    }
    const options = {
      strategy,
      ignore_whitespace: ignoreWhitespace,
      recurse_submodules: false,
    };

    try {
      const outcome = await invoke<
        | "AlreadyUpToDate"
        | "Resolved"
        | { FastForwarded: { commits: number } }
        | { Integrated: { commits: number; strategy: string } }
        | { Conflicted: { files: string[]; autostash: unknown } }
        | { StashRestoreConflict: { files: string[] } }
        | { SubmoduleSyncFailed: { error: string } }
      >("execute_update", {
        path: repo.path,
        opId,
        options,
      });
      if (isCancelled()) return "已取消";
      if (
        typeof outcome === "object" &&
        ("Conflicted" in outcome || "StashRestoreConflict" in outcome)
      ) {
        // 冲突:弹 UpdateView(pushAfterSuccess=true,解决后自动推送)。
        // 清空 pushQueue 避免UpdateView onFinished 推进连环弹窗。
        pushQueue = [];
        openUpdateThenPush(repo);
        return null;
      }
      if (typeof outcome === "object" && "SubmoduleSyncFailed" in outcome)
        return `子仓库同步失败，已停止推送：${outcome.SubmoduleSyncFailed.error}`;
      // 更新成功 → 推送。
      const r = await invoke<PushOutcome>("repo_push", { path: repo.path });
      if (r === "Success") return "更新后推送成功";
      if (r === "NoUpstream")
        return "更新成功，推送失败，当前分支没有 upstream";
      return "更新成功，推送失败，远端再次领先";
    } catch (e) {
      if (isCancelled() && String(e) === "操作已取消") return "已取消";
      return `失败:${String(e)}`;
    }
  }

  // ── hunk / 行级操作(作用于当前选中文件所属仓库) ──
  async function stageHunk(file: FileDiff, hunk: Hunk) {
    if (!selectedRepoPath) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_stage_hunk", { path: selectedRepoPath, file, hunk });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function unstageHunk(file: FileDiff, hunk: Hunk) {
    if (!selectedRepoPath) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_unstage_hunk", { path: selectedRepoPath, file, hunk });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function stageSelectedLines(
    file: FileDiff,
    hunk: Hunk,
    hunkIdx: number,
  ) {
    const sel = selectedLines.get(hunkIdx);
    if (!sel || sel.size === 0 || !selectedRepoPath) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_stage_lines", {
        path: selectedRepoPath,
        file,
        hunk,
        selected: Array.from(sel),
      });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }

  async function unstageSelectedLines(
    file: FileDiff,
    hunk: Hunk,
    hunkIdx: number,
  ) {
    const sel = selectedLines.get(hunkIdx);
    if (!sel || sel.size === 0 || !selectedRepoPath) return;
    operating = true;
    error = "";
    try {
      await invoke("repo_unstage_lines", {
        path: selectedRepoPath,
        file,
        hunk,
        selected: Array.from(sel),
      });
      await refresh();
    } catch (e) {
      error = String(e);
    } finally {
      operating = false;
    }
  }
</script>

<svelte:window
  onkeydown={(e) => {
    if (e.key !== "Escape") return;
    if (e.defaultPrevented || document.querySelector('[role="dialog"]')) return;
    if (showMore) showMore = false;
    else if (compareResult) {
      if (!cmpActionBusy) compareResult = null;
    } else if (branchDiff) branchDiff = null;
  }}
/>

<main>
  <div class="titlebar-drag-region" data-tauri-drag-region></div>

  <!-- ── 项目选择器覆盖层 ── -->
  {#if showProjectPicker}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="picker-overlay"
      role="dialog"
      aria-modal="true"
      tabindex="-1"
      onclick={(e) => e.target === e.currentTarget && toggleProjectPicker()}
      onkeydown={(e) => e.key === "Escape" && toggleProjectPicker()}
    >
      <ProjectPicker onselect={openProject} />
    </div>
  {/if}

  <!-- ── 新版本提醒条(有更新时显示) ── -->
  <UpdateBanner />

  <!-- ── git 凭据询问弹框(git / ssh 需要账号密码时由后端推送) ── -->
  <AskpassDialog />

  <!-- ── 顶栏 / 标签栏（透明赛博主题下融合为指挥桥）── -->
  <div
    class="command-deck"
    class:cyber-busy={loading || operating || generating}
    data-tauri-drag-region
  >
    <header class="topbar" data-tauri-drag-region="deep">
      <span class="logo" class:logo-glitch={logoGlitch}>GitSail</span>
      <div class="path-bar">
        {#if project}
          <button
            class="current-path"
            onclick={toggleProjectPicker}
            disabled={loading || operating || generating}
            title="点击切换项目 · {project.path}"
            >{repoLabel(project.path)}{workspace
              ? " · " +
                (repos.length - submodules.length) +
                " 个仓库" +
                (submodules.length
                  ? " · " + submodules.length + " 个子模块"
                  : "")
              : ""}</button
          >
          <button
            class="btn-refresh"
            onclick={() => {
              pulseLogo();
              refresh();
            }}
            disabled={loading || operating}
            title="刷新所有仓库（含子仓库的外部改动）">↻</button
          >
        {:else}
          <button
            class="current-path-empty"
            onclick={toggleProjectPicker}
            disabled={loading}>选择项目…</button
          >
        {/if}
      </div>
      {#if project && repos.length}
        <div class="remote-actions">
          <!-- 日常主操作常驻可见,不埋进菜单 -->
          <button
            class="btn-remote"
            disabled={loading || operating}
            title="将各仓库更新到各自远程最新提交"
            onclick={openUpdateAll}>全部更新</button
          >
          <button
            class="btn-remote"
            disabled={loading || operating || !repos.some((r) => r.ahead > 0)}
            title="将各仓库推送到各自远程"
            onclick={doPushAll}>全部推送</button
          >
          <!-- 次要操作收进「⋯ 更多」,给顶栏减负 -->
          <div class="more-wrap">
            <button
              class="btn-remote"
              class:active={showMore}
              disabled={loading || operating}
              title="更多操作：Stash / Tags / 远程仓库"
              onclick={() => (showMore = !showMore)}>⋯ 更多</button
            >
            {#if showMore}
              <!-- 点击空白处关闭菜单 -->
              <button
                class="more-backdrop"
                aria-label="关闭菜单"
                tabindex="-1"
                onclick={() => (showMore = false)}
              ></button>
              <div class="more-menu" role="menu">
                {#if !workspace || submodules.length}
                  <button
                    class="more-item"
                    role="menuitem"
                    disabled={!submodules.some(
                      (repo) => repo.subStatus !== "Unavailable",
                    )}
                    title="未初始化的子仓库执行 init，已初始化的在各自当前分支更新（留在原分支）"
                    onclick={() => {
                      showMore = false;
                      openUpdate(submodules, "更新子仓库");
                    }}>更新子仓库</button
                  >
                {/if}
                <button
                  class="more-item"
                  disabled={!activeRepo}
                  role="menuitem"
                  title="储藏管理：把工作区改动暂存起来，或应用/弹出/丢弃已有储藏（git stash）"
                  onclick={() => {
                    showMore = false;
                    showStash = true;
                  }}>Stash</button
                >
                <button
                  class="more-item"
                  disabled={!activeRepo}
                  role="menuitem"
                  title="标签管理：列出/删除/推送 tag，或在 HEAD 创建 tag（git tag）"
                  onclick={() => {
                    showMore = false;
                    showTags = true;
                  }}>Tags</button
                >
                <button
                  class="more-item"
                  disabled={!activeRepo}
                  role="menuitem"
                  title="远程仓库管理：添加/修改/删除 remote（git remote）"
                  onclick={() => {
                    showMore = false;
                    showRemotes = true;
                  }}>管理远程仓库</button
                >
                <button
                  class="more-item"
                  disabled={!activeRepo}
                  role="menuitem"
                  title="清理未跟踪文件：预览并删除工作区里未跟踪的文件（git clean，不含被忽略的文件）"
                  onclick={() => {
                    showMore = false;
                    showClean = true;
                  }}>清理未跟踪文件</button
                >
              </div>
            {/if}
          </div>
        </div>
      {/if}
      <button
        class="btn-settings"
        onclick={() => (showSettings = true)}
        title="设置:更新策略等全局配置"
        aria-label="设置">⚙</button
      >
    </header>

    <!-- ── 标签栏 ── -->
    <nav class="tab-bar">
      <button
        class="tab-btn"
        class:tab-active={tab === "changes"}
        onclick={() => (tab = "changes")}
        title="Changes:查看各仓库工作区改动,暂存/丢弃文件并统一提交"
      >
        Changes
      </button>
      <button
        class="tab-btn"
        class:tab-active={tab === "history"}
        onclick={() => (tab = "history")}
        title="History:浏览提交历史与分支图,查看每个提交的文件改动"
      >
        History
      </button>
      {#if project && activeRepo}
        <button
          class="repo-branch-btn tab-branch-btn"
          onclick={() => (branchPickerRepo = activeRepo!.path)}
          title="当前分支:点击切换分支、合并或变基"
        >
          {#if activeRepo.branch != null}
            <span class="repo-branch" title={activeRepo.branch}
              >{activeRepo.branch}</span
            >
            {#if activeRepo.ahead > 0}<span class="badge ahead"
                >↑{activeRepo.ahead}</span
              >{/if}
            {#if activeRepo.behind > 0}<span class="badge behind"
                >↓{activeRepo.behind}</span
              >{/if}
          {:else}
            <span class="repo-branch detached">(detached)</span>
          {/if}
        </button>
      {/if}
      {#if workspace}
        <label class="root-picker">
          当前仓库
          <select
            value={path}
            onchange={(e) => selectRoot(e.currentTarget.value)}
            disabled={operating ||
              amendMode ||
              loading ||
              !initializedRepos.length}
            title={path}
          >
            {#if !activeRepo}<option value={path} disabled>仓库不可用</option
              >{/if}
            {#each initializedRepos as repo (repo.path)}
              <option value={repo.path}>{repo.label}</option>
            {/each}
          </select>
        </label>
      {/if}
    </nav>
  </div>

  {#if workspaceWarnings.length}
    <pre class="error">{workspaceWarnings.join("\n")}</pre>
  {/if}
  {#if tab === "changes"}
    {#if error}
      <pre class="error">{error}</pre>
    {/if}

    {#if project}
      {#if inConflict && conflictState}
        <div class="conflict-banner" role="alert">
          <span class="cb-icon">⚠</span>
          <span class="cb-text">
            {#if conflictState.kind !== "None"}
              {INTEGRATION_LABEL[conflictState.kind]}进行中
            {:else if conflictState.autostash}
              自动储藏还原中
            {:else}
              工作区有未合并的文件
            {/if}
            {#if conflictState.files.length}
              · {conflictState.files.length} 个冲突文件
            {/if}
          </span>
          <button
            class="cb-btn cb-resolve"
            onclick={() => openConflictResolution()}
            title="进入冲突解决界面逐个处理"
          >
            {conflictState.files.length
              ? "解决冲突"
              : conflictState.kind === "None"
                ? "完成还原"
                : "继续整合"}
          </button>
          <button
            class="cb-btn cb-abort"
            onclick={abortFromBanner}
            title={conflictState.kind !== "None"
              ? "放弃整合,回到整合前的状态"
              : "放弃还原,回到整合后状态(改动保留在 stash)"}
          >
            {conflictState.kind !== "None" ? "放弃整合" : "放弃还原"}
          </button>
        </div>
      {/if}
      <!-- 子仓库冲突:顶层 conflictState 只看主仓,这些冲突过去在主界面完全不可见。
           继续 / 放弃都针对具体仓库,交给冲突窗口内的按钮,这里只给入口。 -->
      {#each pendingSubs as sub (sub.path)}
        <div class="conflict-banner" role="alert">
          <span class="cb-icon">⚠</span>
          <span class="cb-text">
            {sub.parentPath ? "子模块" : "仓库"}「{sub.label}」·
            {#if sub.conflicted.length > 0}
              {sub.conflicted.length} 个冲突文件
            {:else}
              {INTEGRATION_LABEL[sub.integration]}进行中,冲突已解决,待继续
            {/if}
          </span>
          <button
            class="cb-btn cb-resolve"
            onclick={() => openConflictResolutionFor(sub.path)}
            title="打开该子仓库的冲突解决窗口(继续 / 放弃整合都在窗口内)"
          >
            解决冲突
          </button>
        </div>
      {/each}
      <div class="split">
        <!-- ── 左侧:主仓库 + 各子仓库,每个都能独立暂存/提交 ── -->
        <aside
          class="file-list"
          class:workspace
          style={fileListWidth !== null ? `width:${fileListWidth}px` : ""}
        >
          <div class="repo-scroll">
            <!-- 未暂存区:各仓库分组(含仓库操作按钮) + 未暂存目录树 -->
            <section class="zone">
              <h2 class="zone-title zone-unstaged">
                <span class="zone-icon">—</span>
                未暂存
                <span class="zone-badge">{totalUnstaged}</span>
              </h2>
              {#each repos as repo (repo.path)}
                <div
                  class="repo-group"
                  class:module={workspace && repo.parentPath !== null}
                  style:--depth={repo.depth}
                >
                  <div class="repo-grouphead">
                    {#if workspace && !repo.parentPath}
                      <span class="repo-title" title={repo.path}
                        >{repo.label}</span
                      >
                    {:else if repo.isMain}
                      <span class="repo-title main">主仓库 · {repo.label}</span>
                    {:else}
                      <span class="sub-dot sub-{repo.subStatus?.toLowerCase()}"
                        >●</span
                      >
                      <span class="repo-title" title={repo.path}
                        >{workspace ? repo.subRelPath : repo.label}</span
                      >
                      <span class="sub-state"
                        >{repo.subStatus
                          ? SUB_STATE_LABEL[repo.subStatus]
                          : ""}</span
                      >
                    {/if}
                    {#if repo.branch != null}
                      <button
                        class="repo-branch-btn"
                        onclick={() => (branchPickerRepo = repo.path)}
                        title="点击切换分支"
                      >
                        <span class="repo-branch">{repo.branch}</span>
                        {#if repo.ahead > 0}<span class="badge ahead"
                            >↑{repo.ahead}</span
                          >{/if}
                        {#if repo.behind > 0}<span class="badge behind"
                            >↓{repo.behind}</span
                          >{/if}
                      </button>
                    {:else if isInitialized(repo)}
                      <button
                        class="repo-branch-btn"
                        onclick={() => (branchPickerRepo = repo.path)}
                        title="点击切换分支"
                      >
                        <span class="repo-branch detached">(detached)</span>
                      </button>
                    {/if}
                  </div>
                  {#if isInitialized(repo)}
                    <div class="repo-manage">
                      <button
                        class="sub-btn sub-btn-stage"
                        disabled={operating || repo.unstaged.length === 0}
                        title="暂存该仓库全部改动"
                        onclick={() => stageAll(repo.path)}>+ 全部暂存</button
                      >
                      <button
                        class="sub-btn sub-btn-update"
                        disabled={operating}
                        title="更新此仓库的当前分支"
                        onclick={() => openUpdateRepo(repo)}>↓ 更新</button
                      >
                      <button
                        class="sub-btn sub-btn-push"
                        disabled={operating || repo.ahead === 0}
                        title="推送此仓库当前分支到远程"
                        onclick={() => openPushDialog(repo)}>↑ 推送</button
                      >
                      {#if repo.parentPath}
                        <button
                          class="sub-btn sub-btn-sync"
                          disabled={operating}
                          title="同步子仓库 URL 配置（sync）"
                          onclick={() => syncSubmodule(repo)}>⇄ 同步</button
                        >
                      {/if}
                    </div>
                  {/if}
                  {#if repo.subStatus === "Uninitialized"}
                    <div class="repo-manage">
                      <button
                        class="sub-btn sub-btn-update"
                        disabled={operating}
                        onclick={() => openUpdateRepo(repo)}
                        >初始化子模块</button
                      >
                    </div>
                  {:else if repo.subStatus === "Unavailable"}
                    <p class="muted">子模块无法读取</p>
                  {:else if repo.unstaged.length === 0 && !clActive(repo.path)}
                    <p class="muted">无改动</p>
                  {:else}
                    <!-- 变更集工具栏:活跃组切换 + 新建 -->
                    <div class="cl-bar">
                      {#if clActive(repo.path)}
                        <span class="cl-bar-label">活跃</span>
                        <select
                          class="cl-active-select"
                          value={clStore[repo.path]?.activeId}
                          title="新改动归入活跃变更集"
                          onchange={(e) =>
                            setActiveChangelist(
                              repo.path,
                              e.currentTarget.value,
                            )}
                        >
                          {#each clStore[repo.path]?.lists ?? [] as l (l.id)}
                            <option value={l.id}>{l.name}</option>
                          {/each}
                        </select>
                      {/if}
                      <button
                        class="cl-add-btn"
                        disabled={operating}
                        title="新建变更集(分组未暂存改动,可按组提交)"
                        onclick={() => startNewChangelist(repo.path)}
                        >＋ 变更集</button
                      >
                    </div>

                    {#if clEditing && clEditing.repoPath === repo.path}
                      <div class="cl-edit">
                        <!-- svelte-ignore a11y_autofocus -->
                        <input
                          class="cl-edit-input"
                          placeholder="变更集名称"
                          autofocus
                          bind:value={clEditing.value}
                          onkeydown={(e) => {
                            if (e.key === "Enter") confirmClEditing();
                            else if (e.key === "Escape") clEditing = null;
                          }}
                        />
                        <button class="cl-edit-ok" onclick={confirmClEditing}
                          >{clEditing.mode === "new" ? "新建" : "改名"}</button
                        >
                        <button
                          class="cl-edit-cancel"
                          onclick={() => (clEditing = null)}>取消</button
                        >
                      </div>
                    {/if}

                    {#if clActive(repo.path)}
                      {#each clGroups(repo) as g (g.list.id)}
                        <div class="cl-group">
                          <div class="cl-group-head">
                            <span class="cl-name">{g.list.name}</span>
                            {#if g.list.id === clStore[repo.path]?.activeId}
                              <span class="cl-active-tag">活跃</span>
                            {/if}
                            <span class="cl-count">{g.files.length}</span>
                            <button
                              class="cl-commit-btn"
                              disabled={operating ||
                                amendMode ||
                                !commitMessage.trim() ||
                                g.files.length === 0}
                              title="只提交此变更集的文件(忽略其它已暂存改动)"
                              onclick={() => commitChangelist(repo, g.files)}
                              >提交此变更集</button
                            >
                            {#if g.list.id !== CL_DEFAULT}
                              <button
                                class="cl-mini"
                                title="重命名"
                                onclick={() =>
                                  startRenameChangelist(repo.path, g.list.id)}
                                >✎</button
                              >
                              <button
                                class="cl-mini"
                                title="删除(文件移回默认)"
                                onclick={() =>
                                  deleteChangelist(repo.path, g.list.id)}
                                >×</button
                              >
                            {/if}
                          </div>
                          {#if g.files.length > 0}
                            <FileTree
                              files={g.files}
                              selectedPath={selKey(repo, "unstaged")}
                              kind="unstaged"
                              {operating}
                              onSelect={(f) =>
                                selectFile(repo.path, f, "unstaged")}
                              onStage={(p) => stagePaths(repo.path, p)}
                              onUnstage={(p) => unstagePaths(repo.path, p)}
                              onDiscard={(p) => discardPaths(repo.path, p)}
                              onView={(f) => openFileViewer(repo.path, f.path)}
                              moveTargets={clStore[repo.path]?.lists ?? []}
                              clOf={(f) =>
                                clOfFile(clStore[repo.path]!, f.path)}
                              onMove={(f, id) =>
                                moveFileToChangelist(repo.path, f.path, id)}
                            />
                          {:else}
                            <p class="cl-empty">（空 — 用文件右侧下拉移入)</p>
                          {/if}
                        </div>
                      {/each}
                    {:else}
                      <FileTree
                        files={repo.unstaged}
                        selectedPath={selKey(repo, "unstaged")}
                        kind="unstaged"
                        {operating}
                        onSelect={(f) => selectFile(repo.path, f, "unstaged")}
                        onStage={(p) => stagePaths(repo.path, p)}
                        onUnstage={(p) => unstagePaths(repo.path, p)}
                        onDiscard={(p) => discardPaths(repo.path, p)}
                        onView={(f) => openFileViewer(repo.path, f.path)}
                      />
                    {/if}
                  {/if}
                </div>
              {/each}
            </section>

            <!-- 已暂存区:仅列出有已暂存改动的仓库,作为待提交预览 -->
            {#if totalStaged > 0}
              <section class="zone">
                <h2 class="zone-title zone-staged">
                  <span class="zone-icon">✓</span>
                  已暂存
                  <span class="zone-badge">{totalStaged}</span>
                </h2>
                {#each repos as repo (repo.path)}
                  {#if repo.staged.length > 0}
                    <div class="repo-group">
                      <div class="repo-grouphead">
                        {#if repo.isMain}
                          <span class="repo-title main"
                            >主仓库 · {repo.label}</span
                          >
                        {:else}
                          <span class="repo-title" title={repo.path}
                            >{repo.label}</span
                          >
                        {/if}
                        {#if repo.branch != null}
                          <button
                            class="repo-branch-btn"
                            onclick={() => (branchPickerRepo = repo.path)}
                            title="点击切换分支"
                          >
                            <span class="repo-branch">{repo.branch}</span>
                            {#if repo.ahead > 0}<span class="badge ahead"
                                >↑{repo.ahead}</span
                              >{/if}
                            {#if repo.behind > 0}<span class="badge behind"
                                >↓{repo.behind}</span
                              >{/if}
                          </button>
                        {:else if isInitialized(repo)}
                          <button
                            class="repo-branch-btn"
                            onclick={() => (branchPickerRepo = repo.path)}
                            title="点击切换分支"
                          >
                            <span class="repo-branch detached">(detached)</span>
                          </button>
                        {/if}
                      </div>
                      <div class="repo-manage">
                        <button
                          class="sub-btn sub-btn-unstage"
                          disabled={operating}
                          title="取消该仓库全部暂存"
                          onclick={() => unstageAll(repo.path)}
                          >- 取消全部</button
                        >
                      </div>
                      <FileTree
                        files={repo.staged}
                        selectedPath={selKey(repo, "staged")}
                        kind="staged"
                        {operating}
                        onSelect={(f) => selectFile(repo.path, f, "staged")}
                        onStage={(p) => stagePaths(repo.path, p)}
                        onUnstage={(p) => unstagePaths(repo.path, p)}
                        onDiscard={(p) => discardPaths(repo.path, p)}
                        onView={(f) => openFileViewer(repo.path, f.path)}
                      />
                    </div>
                  {/if}
                {/each}
              </section>
            {/if}

            <!-- 冲突:主仓库 + 各子仓库分组(子仓库冲突只有这里能发现) -->
            {#if totalConflicted > 0}
              <section class="zone">
                <h2 class="zone-title zone-conflict">
                  <span class="zone-icon">!</span>
                  冲突
                  <span class="zone-badge">{totalConflicted}</span>
                </h2>
                {#each conflictedRepos as repo (repo.path)}
                  <div class="repo-group">
                    <div class="repo-grouphead">
                      {#if repo.isMain}
                        <span class="repo-title main"
                          >主仓库 · {repo.label}</span
                        >
                      {:else}
                        {#if repo.parentPath}
                          <span
                            class="sub-dot sub-{repo.subStatus?.toLowerCase()}"
                            >●</span
                          >
                        {/if}
                        <span class="repo-title" title={repo.path}
                          >{repo.label}</span
                        >
                      {/if}
                      <span class="zone-badge">{repo.conflicted.length}</span>
                      <button
                        class="sub-btn"
                        onclick={() => openConflictResolutionFor(repo.path)}
                        title="打开该仓库的冲突解决窗口"
                      >
                        解决冲突
                      </button>
                    </div>
                    <ul>
                      {#each repo.conflicted as c}
                        <li>
                          <button
                            class="file-item conflict conflict-clickable"
                            onclick={() =>
                              openConflictResolutionFor(repo.path, c)}
                            title="点击解决该文件的冲突"
                          >
                            {c}
                          </button>
                        </li>
                      {/each}
                    </ul>
                  </div>
                {/each}
              </section>
            {/if}
          </div>

          <!-- 统一提交区(所有有暂存改动的仓库套用同一条 message) -->
          <div class="commit-area">
            <label class="amend-toggle">
              <input
                type="checkbox"
                checked={amendMode}
                disabled={operating || (!amendMode && !activeRepo)}
                onchange={(e) => toggleAmend(e.currentTarget.checked)}
              />
              修改{amendLabel}上次提交（amend）
            </label>
            {#if aiEnabled && !amendMode && totalStaged > 0}
              {#if hasChangelistFiles}
                <textarea
                  bind:value={commitMessage}
                  placeholder="变更集提交信息"
                  rows={2}
                  disabled={operating}></textarea>
              {/if}
              <!-- ── AI 多框列表:每仓库独立 message + 生成按钮 ── -->
              <div class="ai-commit-list">
                <button
                  class="btn-ai-all"
                  disabled={generating || operating}
                  onclick={generateAll}
                  >{generating
                    ? `生成中… ${generatingIndex}/${stagedRepos.length}`
                    : "✨ 全部生成"}</button
                >
                {#each stagedRepos as r (r.path)}
                  <div class="ai-commit-row">
                    <div class="ai-row-head">
                      <span>{r.label}</span>
                      <button
                        class="ai-gen"
                        disabled={generating || operating}
                        onclick={() => generateForRepo(r)}
                        >{generatingRepo === r.path
                          ? "生成中…"
                          : "✨ 生成"}</button
                      >
                    </div>
                    <textarea
                      bind:value={commitMessages[r.path]}
                      placeholder="提交信息(可生成后编辑)"
                      rows={2}
                      disabled={operating}></textarea>
                    {#if aiError[r.path]}
                      <p class="ai-err">{aiError[r.path]}</p>
                    {/if}
                  </div>
                {/each}
                <button
                  class="btn-commit"
                  disabled={operating}
                  onclick={doCommit}
                  title="把每个仓库的暂存改动各自提交(统一提交)"
                  >提交全部（{totalStaged} 个文件）</button
                >
              </div>
            {:else if totalStaged === 0 && !amendMode && !hasChangelistFiles}
              <p class="muted">暂存文件以创建提交</p>
            {:else}
              <textarea
                bind:value={commitMessage}
                placeholder="提交信息（必填）"
                rows={3}
                disabled={operating}></textarea>
              {#if amendMode}
                <p class="commit-targets muted">
                  仅修改{amendLabel}的上次提交
                </p>
              {:else if totalStaged}
                <p class="commit-targets">将提交：{commitSummary}</p>
              {:else}
                <p class="commit-targets muted">填写信息后可在变更集旁提交</p>
              {/if}
              <div class="commit-bar">
                {#if !amendMode}
                  <label class="push-toggle" title="提交成功后自动推送到远程">
                    <input
                      type="checkbox"
                      checked={commitThenPush}
                      disabled={operating}
                      onchange={(e) =>
                        toggleCommitThenPush(e.currentTarget.checked)}
                    />
                    提交后推送
                  </label>
                {/if}
                <button
                  class="btn-commit"
                  disabled={operating ||
                    !commitMessage.trim() ||
                    (amendMode ? !activeRepo : !totalStaged)}
                  onclick={amendMode ? doAmend : doCommit}
                  title={amendMode
                    ? "用当前消息修改" +
                      amendLabel +
                      "的上次提交（git commit --amend）"
                    : commitThenPush
                      ? "提交并推送：提交到所有有暂存内容的仓库，成功后自动推送"
                      : "把暂存的改动提交到所有有暂存内容的仓库（统一提交）"}
                  >{amendMode
                    ? "修改上次提交"
                    : commitThenPush
                      ? `提交并推送（${totalStaged} 个文件）`
                      : `提交（${totalStaged} 个文件）`}</button
                >
              </div>
            {/if}
            {#if commitResult}
              <p class="commit-ok">{commitResult}</p>
            {/if}
          </div>
        </aside>

        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <div
          class="split-handle"
          data-split="changes"
          role="separator"
          aria-orientation="vertical"
          aria-label="调整文件列表宽度"
          tabindex="0"
          onpointerdown={startChangesResize}
          ondblclick={resetChangesWidth}
          onkeydown={(e) => {
            if (e.key === "ArrowLeft") {
              e.preventDefault();
              nudgeChangesWidth(-16);
            } else if (e.key === "ArrowRight") {
              e.preventDefault();
              nudgeChangesWidth(16);
            }
          }}
        ></div>

        <!-- ── 右侧:diff 视图 ── -->
        <section class="diff-view">
          {#if diffLoading}
            <p class="muted placeholder">加载 diff 中…</p>
          {:else if selectedFile}
            <DiffView
              compact
              files={[selectedFile]}
              repoPath={selectedRepoPath ?? path}
              revision={null}
              interactive
              {selectedLines}
              onToggleLine={toggleLine}
              onStageHunk={(hunk) => stageHunk(selectedFile!, hunk)}
              onStageLines={(hunk, hi) =>
                stageSelectedLines(selectedFile!, hunk, hi)}
              onUnstageHunk={(hunk) => unstageHunk(selectedFile!, hunk)}
              onUnstageLines={(hunk, hi) =>
                unstageSelectedLines(selectedFile!, hunk, hi)}
              {activeList}
              {operating}
              onFileHistory={(filePath) => {
                fileHistoryPath = filePath;
                fileHistoryRepoPath = selectedRepoPath ?? path;
                showFileHistory = true;
              }}
              onBlame={(filePath) => {
                blamePath = filePath;
                blameRepoPath = selectedRepoPath ?? path;
                showBlame = true;
              }}
              onClose={clearFileSelection}
            />
          {:else if selectedFilePath}
            <div class="muted placeholder diff-empty-card">
              <span>该文件无差异内容</span>
              <button
                class="diff-empty-close"
                onclick={clearFileSelection}
                title="关闭右侧预览"
                aria-label="关闭右侧预览">✕</button
              >
            </div>
          {/if}
        </section>
      </div>
    {/if}

    {#if !project && !error && !loading}
      <p class="hint">打开 Git 仓库或工作区以查看 Changes</p>
    {/if}
  {:else if tab === "history" && project && repos.length}
    {#key JSON.stringify([project.path, workspaceRoots])}
      <HistoryView
        bind:this={historyView}
        path={project.path}
        roots={workspaceRoots}
        activePath={path}
        onSelectRoot={selectRoot}
        {submodules}
        onFileHistory={(filePath, repoPath) => {
          fileHistoryPath = filePath;
          fileHistoryRepoPath = repoPath;
          showFileHistory = true;
        }}
        onUndoable={showUndoToast}
      />
    {/key}
  {/if}

  <!-- ── 全部更新弹层(主仓库 update + 各子仓库 update --remote) ── -->
  {#if showUpdate && project}
    <div class="update-overlay">
      <div class="update-modal">
        <!-- key 绑定目标仓:队列推进时(pushTargetPath 变)强制重新挂载,重跑 onMount。 -->
        {#key pushAfterSuccess ? pushTargetPath : path}
          <UpdateView
            path={pushAfterSuccess ? pushTargetPath : path}
            submodules={updateSubmodules}
            title={updateTitle}
            subsOnly={updateSubsOnly}
            {pushAfterSuccess}
            onRefresh={refresh}
            onClose={() => {
              showUpdate = false;
              pushAfterSuccess = false;
              pushQueue = []; // 取消/放弃:停止整个队列
            }}
            onFinished={pushQueue.length > 0 ? onPushQueueItemDone : undefined}
          />
        {/key}
      </div>
    </div>
  {/if}

  <!-- ── Push 对话框(待推预览 + force-with-lease + 进度) ── -->
  {#if pushDialogRepo}
    <PushDialog
      path={pushDialogRepo.path}
      label={pushDialogRepo.label}
      onClose={(pushed) => {
        pushDialogRepo = null;
        if (pushed) void refresh();
      }}
    />
  {/if}

  <!-- ── 提交前检查对话框(有警告时弹,决策后释放 doCommit/doAmend) ── -->
  {#if precommitState}
    <PrecommitCheckDialog
      warnings={precommitState.warnings}
      onDecide={(proceed) => {
        const s = precommitState;
        precommitState = null;
        s?.resolve(proceed);
      }}
    />
  {/if}

  <!-- ── Toast 通知(静默更新结果) ──
       key:按 toast.id 强制重挂载;进度提示复用同 id 仅更新文案,避免重放进场动画 -->
  {#if toast}
    {#key toast.id}
      <Toast
        message={toast.message}
        kind={toast.kind}
        duration={toast.duration}
        closable={toast.closable}
        action={toast.action}
        onClose={closeToast}
      />
    {/key}
  {/if}

  <!-- ── 文件查看器(整文件 + 行内变更标记) ── -->
  {#if fileViewer}
    <FileViewer
      repoPath={fileViewer.repoPath}
      filePath={fileViewer.filePath}
      onClose={() => (fileViewer = null)}
    />
  {/if}

  <!-- ── 文件历史弹窗 ── -->
  {#if showFileHistory}
    <FileHistory
      path={fileHistoryRepoPath}
      filePath={fileHistoryPath}
      onClose={() => (showFileHistory = false)}
    />
  {/if}

  {#if showBlame}
    <BlameView
      path={blameRepoPath}
      filePath={blamePath}
      onClose={() => (showBlame = false)}
      onViewFile={() => openFileViewer(blameRepoPath, blamePath)}
    />
  {/if}

  {#if branchPickerRepo}
    <BranchPicker
      repoPath={branchPickerRepo}
      onClose={() => (branchPickerRepo = null)}
      onSwitched={refresh}
      onUndoable={showUndoToast}
      onConflict={(d) => {
        branchPickerRepo = null;
        void openConflictResolutionFor(d.repoPath);
      }}
      onShowDiff={(d) => {
        const rp = branchPickerRepo ?? path;
        branchPickerRepo = null;
        branchDiff = { ...d, repoPath: rp };
      }}
      onCompare={(d) => {
        branchPickerRepo = null;
        closeCompareCommit();
        compareResult = d;
      }}
      onNotice={(msg, kind) => showToast(msg, kind ?? "success")}
    />
  {/if}

  <!-- ── 分支 ↔ 工作区差异弹层(Show Diff with Working Tree) ── -->
  {#if branchDiff}
    <div class="update-overlay">
      <div class="branch-diff-modal">
        <div class="bd-header">
          <h2 class="bd-title">
            <span class="bd-branch">{branchDiff.branch}</span> ↔ 工作区
          </h2>
          <button
            class="bd-close"
            onclick={() => (branchDiff = null)}
            title="关闭">✕</button
          >
        </div>
        {#if branchDiff.files.length === 0}
          <p class="diff-empty">工作区与该分支无差异</p>
        {:else}
          <div class="branch-diff-body">
            <DiffView
              files={branchDiff.files}
              repoPath={branchDiff.repoPath}
              revision={null}
            />
          </div>
        {/if}
      </div>
    </div>
  {/if}

  <!-- ── 分支↔当前提交对比弹层(Compare with Current) ── -->
  {#if compareResult}
    <div class="update-overlay">
      <div class="branch-diff-modal cmp-modal">
        <div class="bd-header">
          <h2 class="bd-title">
            对比 <span class="bd-branch">{compareResult.branch}</span> ↔ 当前分支
          </h2>
          <div class="cmp-actions">
            <button
              class="cmp-action-btn"
              disabled={cmpActionBusy}
              onclick={() => void compareIntegrate("merge")}
              title="将「{compareResult.branch}」合并到当前分支"
              >合并到当前</button
            >
            <button
              class="cmp-action-btn"
              disabled={cmpActionBusy}
              onclick={() => void compareIntegrate("rebase")}
              title="将当前分支变基到「{compareResult.branch}」"
              >变基到此分支</button
            >
            <button
              class="bd-close"
              disabled={cmpActionBusy}
              onclick={() => {
                if (cmpActionBusy) return;
                compareResult = null;
                closeCompareCommit();
              }}
              title="关闭">✕</button
            >
          </div>
        </div>
        <div class="branch-diff-body cmp-body">
          <div class="cmp-commits">
            {#snippet commitList(entries: LogEntry[])}
              <ul class="cmp-list">
                {#each entries as c (c.full_sha)}
                  <li>
                    <button
                      class="cmp-row"
                      class:cmp-row-active={cmpCommitSha === c.full_sha}
                      title={c.message}
                      onclick={() => void selectCompareCommit(c)}
                    >
                      <span class="cmp-sha">{c.sha}</span>
                      <span class="cmp-msg">{c.message}</span>
                      <span class="cmp-rmeta">{c.author} · {c.date}</span>
                    </button>
                  </li>
                {/each}
              </ul>
            {/snippet}
            {#if compareResult.incoming.length === 0 && compareResult.outgoing.length === 0}
              <p class="diff-empty">两分支提交一致,无独有提交</p>
            {:else}
              <section class="cmp-section">
                <h3 class="cmp-head">
                  <span class="cmp-branch">{compareResult.branch}</span>
                  领先当前
                  <span class="cmp-count">{compareResult.incoming.length}</span>
                </h3>
                {#if compareResult.incoming.length === 0}
                  <p class="cmp-none">无</p>
                {:else}
                  {@render commitList(compareResult.incoming)}
                {/if}
              </section>
              <section class="cmp-section">
                <h3 class="cmp-head">
                  当前领先 <span class="cmp-branch">{compareResult.branch}</span
                  >
                  <span class="cmp-count">{compareResult.outgoing.length}</span>
                </h3>
                {#if compareResult.outgoing.length === 0}
                  <p class="cmp-none">无</p>
                {:else}
                  {@render commitList(compareResult.outgoing)}
                {/if}
              </section>
            {/if}
          </div>
          {#if cmpCommitSha}
            <aside class="cmp-detail">
              <div class="cmp-detail-head">
                <span class="cmp-detail-sha">{cmpCommitSha.slice(0, 8)}</span>
                <button
                  class="cmp-detail-close"
                  onclick={closeCompareCommit}
                  title="关闭提交详情"
                  aria-label="关闭提交详情">✕</button
                >
              </div>
              {#if cmpCommitLoading}
                <p class="cmp-detail-muted">加载提交详情中…</p>
              {:else if cmpCommitError}
                <pre class="cmp-detail-error">{cmpCommitError}</pre>
              {:else}
                <pre class="cmp-detail-msg">{cmpCommitMsg}</pre>
                {#if cmpCommitFiles.length === 0}
                  <p class="cmp-detail-muted">该提交无文件改动</p>
                {:else}
                  <div class="cmp-detail-diff">
                    <DiffView
                      compact
                      files={cmpCommitFiles}
                      repoPath={compareResult.repoPath}
                      revision={cmpCommitSha}
                    />
                  </div>
                {/if}
              {/if}
            </aside>
          {/if}
        </div>
      </div>
    </div>
  {/if}

  <!-- ── 全局设置 ── -->
  {#if showSettings}
    <Settings
      onClose={() => (showSettings = false)}
      onAppearanceChanged={(settings) => {
        applyAppearance(settings);
        aiEnabled = settings.ai_enabled;
        aiConfigured = settings.ai_enabled && settings.ai_configured;
      }}
    />
  {/if}

  <!-- ── Stash 储藏管理 ── -->
  {#if showStash && project}
    <StashView
      repos={initializedRepos}
      initialPath={workspace ? path : (selectedRepoPath ?? path)}
      onClose={() => (showStash = false)}
      onChanged={refresh}
      onUndoable={showUndoToast}
      onConflict={(repoPath) => {
        showStash = false;
        void openConflictResolutionFor(repoPath);
      }}
    />
  {/if}

  <!-- ── Tag 管理 ── -->
  {#if showTags && activeRepo}
    <TagView {path} onClose={() => (showTags = false)} onChanged={refresh} />
  {/if}

  <!-- ── 远程仓库管理 ── -->
  {#if showRemotes}
    <RemoteManager
      {path}
      onClose={() => (showRemotes = false)}
      onChanged={refresh}
    />
  {/if}

  <!-- ── 清理未跟踪文件 ── -->
  {#if showClean}
    <CleanDialog
      {path}
      onClose={() => (showClean = false)}
      onCleaned={refresh}
    />
  {/if}
</main>

<style>
  /* ═══════════════════════════════════════════════════
     Base body styles (theme-independent)
     Themes are imported via JS import "../lib/themes.css"
     ═══════════════════════════════════════════════════ */
  :global(body) {
    /* ── Radii (theme-independent) ── */
    --radius-sm: 4px;
    --radius-md: 6px;
    --radius-lg: 8px;
    --radius-xl: 12px;

    margin: 0;
    background: var(--bg-void);
    color: var(--text-primary);
    font-family:
      -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;
    font-size: var(--fs-base, 13px);
    -webkit-font-smoothing: antialiased;
    transition:
      background-color 0.35s ease,
      color 0.35s ease;
  }

  /* ═══ Subtle scanline texture (theme-aware) ═══ */
  :global(body)::after {
    content: "";
    position: fixed;
    inset: 0;
    pointer-events: none;
    z-index: 99999;
    background: repeating-linear-gradient(
      0deg,
      transparent,
      transparent 3px,
      var(--scanline-color, rgba(0, 0, 0, 0.015)) 3px,
      var(--scanline-color, rgba(0, 0, 0, 0.015)) 6px
    );
  }

  main {
    display: flex;
    flex-direction: column;
    height: 100%;
    overflow: hidden;
    overscroll-behavior: none;
  }

  /* 顶栏 + 标签栏容器：默认不参与布局，仅透明赛博主题融合为指挥桥。 */
  .command-deck {
    display: contents;
  }

  /* 透明窗口的内容区轮廓：不参与布局，始终压在内容之上 */
  main::after {
    content: "";
    position: fixed;
    inset: 0;
    border: 0.5px solid rgba(255, 255, 255, 0.09);
    border-radius: 16px;
    pointer-events: none;
    z-index: 100000;
  }

  /* ═══ Global focus ring ═══ */
  :global(*:focus-visible) {
    outline: 2px solid var(--accent-cyan);
    outline-offset: 1px;
    border-radius: 2px;
  }

  /* ═══ Overlay fade-in ═══ */
  @keyframes overlay-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }
  @keyframes modal-in {
    from {
      opacity: 0;
      transform: scale(0.96) translateY(8px);
    }
    to {
      opacity: 1;
      transform: scale(1) translateY(0);
    }
  }

  /* ═══ Button press feedback ═══ */
  :global(button:active:not(:disabled)) {
    transform: scale(0.97);
    transition: transform 0.08s ease;
  }

  /* ══════════════════════════════════════
     TOPBAR — Gradient + subtle edge accent
     ══════════════════════════════════════ */
  .topbar {
    display: flex;
    align-items: center;
    gap: var(--space-md, 12px);
    padding: var(--topbar-py, 8px) var(--topbar-px, 14px);
    background: var(
      --topbar-bg,
      linear-gradient(
        135deg,
        #0d111a 0%,
        #141c28 40%,
        #111928 70%,
        #0d111a 100%
      )
    );
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
    position: relative;
    z-index: 2;
  }
  /* Subtle top-edge accent line */
  .topbar::before {
    content: "";
    position: absolute;
    inset: 0 0 auto 0;
    height: 1px;
    background: var(
      --topbar-accent,
      linear-gradient(
        90deg,
        transparent,
        var(--accent-cyan),
        var(--accent-purple),
        transparent
      )
    );
    opacity: 0.2;
    pointer-events: none;
  }

  .logo {
    font-weight: 800;
    font-size: var(--fs-lg, 15px);
    letter-spacing: 0.02em;
    background: linear-gradient(135deg, var(--accent-neon), var(--accent-cyan));
    -webkit-background-clip: text;
    -webkit-text-fill-color: transparent;
    background-clip: text;
    text-shadow: none;
    flex-shrink: 0;
    transition: filter 0.3s;
  }
  .logo:hover {
    filter: brightness(1.2);
  }

  .path-bar {
    display: flex;
    gap: 6px;
    flex: 1;
    min-width: 0;
  }
  .root-picker {
    display: flex;
    align-items: center;
    margin-left: auto;
    gap: 8px;
    color: var(--text-secondary);
    font-size: 12px;
  }
  .root-picker select {
    max-width: min(42vw, 380px);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    background: var(--bg-surface);
    color: var(--text-primary);
    padding: 4px 6px;
  }
  .current-path {
    min-width: 0;
    flex: 1;
    max-width: 360px;
    background: var(--bg-surface) !important;
    border: 1px solid var(--border-default) !important;
    border-radius: var(--radius-md);
    color: var(--text-primary) !important;
    padding: 6px 10px !important;
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    font-size: var(--fs-code, 12px);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
    cursor: pointer;
    transition:
      border-color 0.2s,
      box-shadow 0.2s;
  }
  .current-path:hover:not(:disabled) {
    border-color: var(--accent-cyan) !important;
    box-shadow: 0 0 8px rgba(var(--cyan-rgb), 0.15);
    background: var(--bg-elevated) !important;
  }
  .current-path-empty {
    flex: 1;
    max-width: 360px;
    background: var(--bg-surface) !important;
    border: 1px dashed var(--border-default) !important;
    border-radius: var(--radius-md);
    color: var(--text-muted) !important;
    padding: 6px 10px !important;
    font-size: 12px;
    text-align: left;
    cursor: pointer;
    transition:
      border-color 0.2s,
      box-shadow 0.2s;
  }
  .current-path-empty:hover:not(:disabled) {
    border-color: var(--accent-cyan) !important;
    box-shadow: 0 0 8px rgba(var(--cyan-rgb), 0.15);
  }
  .path-bar button {
    background: var(--bg-elevated);
    border: 1px solid var(--accent-cyan);
    border-radius: var(--radius-md);
    color: var(--accent-cyan);
    padding: 6px 14px;
    font-size: 12px;
    cursor: pointer;
    transition: all 0.2s;
  }
  .path-bar button:hover:not(:disabled) {
    background: var(--accent-cyan);
    color: #000;
    box-shadow: var(--glow-cyan);
  }
  .path-bar button:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .btn-refresh {
    background: var(--bg-surface) !important;
    border: 1px solid var(--border-default) !important;
    color: var(--text-secondary) !important;
    padding: 6px 10px !important;
    flex-shrink: 0;
  }
  .btn-refresh:hover:not(:disabled) {
    border-color: var(--accent-neon) !important;
    color: var(--accent-neon) !important;
    box-shadow: 0 0 8px rgba(var(--neon-rgb), 0.12);
  }

  /* ═══ TAB BAR ═══ */
  .tab-bar {
    display: flex;
    background: var(--bg-base);
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
  }
  .tab-btn {
    background: transparent;
    border: none;
    border-bottom: 2px solid transparent;
    color: var(--text-primary);
    cursor: pointer;
    font-size: var(--fs-sm, 13px);
    padding: var(--tab-py, 8px) var(--tab-px, 18px);
    transition:
      color 0.2s,
      border-color 0.2s,
      text-shadow 0.2s,
      background 0.15s;
    position: relative;
  }
  .tab-btn:hover {
    color: var(--text-secondary);
    background: rgba(255, 255, 255, 0.02);
  }
  .tab-active {
    color: var(--accent-neon);
    border-bottom-color: var(--accent-neon);
    text-shadow: 0 0 6px rgba(var(--neon-rgb), 0.25);
  }

  /* ═══ PROJECT PICKER ═══ */
  .picker-overlay {
    position: fixed;
    top: 0;
    left: 0;
    right: 0;
    bottom: 0;
    background: rgba(0, 0, 0, 0.75);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
    animation: overlay-in 0.2s ease;
  }
  .picker-overlay > :global(.picker-modal) {
    animation: modal-in 0.25s ease;
  }

  /* ═══ UPDATE OVERLAY ═══ */
  .update-overlay {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.75);
    backdrop-filter: blur(4px);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
    animation: overlay-in 0.2s ease;
  }
  .update-modal {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-lg);
    width: 540px;
    max-width: 92%;
    max-height: 90%;
    overflow-y: auto;
    box-shadow: 0 8px 40px rgba(0, 0, 0, 0.6);
    animation: modal-in 0.25s ease;
  }

  /* ═══ BRANCH DIFF MODAL ═══ */
  .branch-diff-modal {
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-lg);
    width: 760px;
    max-width: 94%;
    max-height: 88%;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    box-shadow: 0 8px 40px rgba(0, 0, 0, 0.6);
    animation: modal-in 0.25s ease;
  }
  .bd-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 16px;
    border-bottom: 1px solid var(--border-default);
    flex-shrink: 0;
  }
  .bd-title {
    margin: 0;
    font-size: var(--fs-lg, 14px);
    font-weight: 600;
    color: var(--text-primary);
  }
  .bd-branch {
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
  }
  .bd-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 16px;
    line-height: 1;
    padding: 4px 8px;
    border-radius: var(--radius-sm);
    transition: all 0.15s;
  }
  .bd-close:hover:not(:disabled) {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .bd-close:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .branch-diff-body {
    flex: 1;
    overflow-y: auto;
    padding: 12px 14px;
  }
  .diff-empty {
    color: var(--text-muted);
    font-size: 12px;
    text-align: center;
    padding: 32px 18px;
    margin: 0;
  }

  /* ═══ COMMIT COMPARE ═══ */
  .cmp-section {
    margin-bottom: 18px;
  }
  .cmp-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 8px;
    font-size: 12px;
    font-weight: 600;
    color: var(--text-secondary);
    border-bottom: 1px solid var(--border-default);
    padding-bottom: 6px;
  }
  .cmp-branch {
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
  }
  .cmp-count {
    background: rgba(var(--purple-rgb), 0.15);
    color: var(--accent-purple);
    font-size: 11px;
    border-radius: 16px;
    padding: 1px 8px;
    border: 1px solid rgba(var(--purple-rgb), 0.2);
  }
  .cmp-none {
    color: var(--text-muted);
    font-size: 12px;
    margin: 0 0 4px;
    padding-left: 2px;
  }
  .cmp-list {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .cmp-row {
    display: flex;
    align-items: baseline;
    gap: 10px;
    width: 100%;
    background: transparent;
    border: none;
    border-bottom: 1px solid var(--border-dim);
    color: inherit;
    text-align: left;
    cursor: pointer;
    padding: 4px 2px;
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .cmp-row:hover {
    background: var(--bg-hover);
  }
  .cmp-row-active {
    background: rgba(var(--cyan-rgb), 0.12);
  }
  .cmp-modal {
    width: 1040px;
  }
  .cmp-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .cmp-action-btn {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    color: var(--text-primary);
    cursor: pointer;
    font-size: 12px;
    padding: 4px 10px;
    white-space: nowrap;
  }
  .cmp-action-btn:hover:not(:disabled) {
    border-color: var(--accent-cyan);
    color: var(--accent-cyan);
  }
  .cmp-action-btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .cmp-body {
    display: flex;
    gap: 12px;
    min-height: 0;
  }
  .cmp-commits {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
  }
  .cmp-detail {
    width: 48%;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    min-width: 0;
    border-left: 1px solid var(--border-default);
    padding-left: 12px;
    overflow-y: auto;
  }
  .cmp-detail-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .cmp-detail-sha {
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    color: var(--accent-gold);
    font-size: 12px;
  }
  .cmp-detail-close {
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 13px;
    line-height: 1;
    padding: 2px 4px;
    border-radius: var(--radius-sm);
  }
  .cmp-detail-close:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .cmp-detail-msg {
    margin: 0 0 8px;
    color: var(--text-primary);
    font-size: 12px;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: inherit;
  }
  .cmp-detail-muted {
    color: var(--text-muted);
    font-size: 12px;
    margin: 0;
  }
  .cmp-detail-error {
    margin: 0;
    color: var(--color-error);
    font-size: 12px;
    white-space: pre-wrap;
  }
  .cmp-detail-diff {
    min-width: 0;
  }
  .cmp-sha {
    color: var(--accent-gold);
    flex-shrink: 0;
  }
  .cmp-msg {
    flex: 1;
    color: var(--text-primary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cmp-rmeta {
    color: var(--text-muted);
    flex-shrink: 0;
    font-size: 11px;
  }

  /* ═══ BADGES ═══ */
  .badge {
    font-size: 11px;
    border-radius: 16px;
    padding: 1px 8px;
  }
  .ahead {
    background: rgba(var(--neon-rgb), 0.12);
    color: var(--accent-neon);
    border: 1px solid rgba(var(--neon-rgb), 0.2);
  }
  .behind {
    background: rgba(var(--cyan-rgb), 0.12);
    color: var(--accent-cyan);
    border: 1px solid rgba(var(--cyan-rgb), 0.2);
  }

  /* ═══ REMOTE ACTIONS ═══ */
  .remote-actions {
    display: flex;
    gap: 6px;
    margin-left: 8px;
    flex-shrink: 0;
  }
  .btn-remote {
    background: var(--bg-surface);
    border: 1px solid var(--accent-cyan);
    border-radius: var(--radius-md);
    color: var(--accent-cyan);
    cursor: pointer;
    font-size: 12px;
    padding: 5px 12px;
    white-space: nowrap;
    transition: all 0.2s;
  }
  .btn-remote:hover:not(:disabled) {
    background: var(--accent-cyan);
    color: #000;
    box-shadow: var(--glow-cyan);
  }
  .btn-remote:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .btn-remote.active {
    background: var(--accent-cyan);
    color: #000;
    box-shadow: var(--glow-cyan);
  }

  /* ═══ MORE DROPDOWN ═══ */
  .more-wrap {
    position: relative;
    display: inline-flex;
  }
  .more-backdrop {
    position: fixed;
    inset: 0;
    background: transparent;
    border: none;
    padding: 0;
    cursor: default;
    z-index: 40;
  }
  .more-menu {
    position: absolute;
    top: calc(100% + 4px);
    right: 0;
    z-index: 50;
    display: flex;
    flex-direction: column;
    min-width: 132px;
    background: var(--bg-elevated);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-md);
    padding: 4px;
    box-shadow: 0 8px 30px rgba(0, 0, 0, 0.6);
    animation: modal-in 0.15s ease;
    transform-origin: top right;
  }
  .more-item {
    background: transparent;
    border: none;
    border-radius: var(--radius-sm);
    color: var(--text-primary);
    cursor: pointer;
    font-size: 12px;
    text-align: left;
    padding: 6px 10px;
    white-space: nowrap;
    transition: background 0.15s;
  }
  .more-item:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .more-item:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .btn-settings {
    margin-left: auto;
    background: transparent;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    font-size: var(--fs-xl, 17px);
    line-height: 1;
    padding: 4px 8px;
    border-radius: var(--radius-sm);
    flex-shrink: 0;
    transition: all 0.15s;
  }
  .btn-settings:hover {
    color: var(--accent-neon);
    background: var(--bg-hover);
    text-shadow: 0 0 6px rgba(var(--neon-rgb), 0.25);
  }

  /* ═══ ERROR & OP MESSAGE ═══ */
  .error {
    background: rgba(var(--error-rgb), 0.1);
    border-bottom: 1px solid rgba(var(--error-rgb), 0.25);
    padding: 8px 14px;
    color: var(--color-error);
    white-space: pre-wrap;
    font-size: 12px;
    margin: 0;
  }

  /* ═══ SPLIT LAYOUT ═══ */
  .split {
    display: flex;
    flex: 1;
    overflow: hidden;
  }

  /* ═══ FILE LIST (LEFT PANEL) ═══ */
  .file-list {
    width: 280px;
    flex-shrink: 0;
    border-right: 1px solid var(--border-default);
    display: flex;
    flex-direction: column;
    background: var(--bg-base);
  }
  .file-list.workspace {
    width: clamp(280px, 28vw, 360px);
  }
  .workspace .repo-grouphead {
    flex-wrap: wrap;
  }
  .workspace .repo-title {
    flex: 1 0 auto;
    max-width: 100%;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .repo-scroll {
    flex: 1;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 0 0 10px;
    contain: layout paint;
  }
  .zone:first-child {
    margin-top: 6px;
  }
  .file-list ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .file-item {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: var(--file-item-py, 4px) 14px var(--file-item-py, 4px)
      var(--file-item-pl, 20px);
    cursor: pointer;
    min-height: 26px;
    transition:
      background 0.15s,
      border-left-color 0.15s;
    border-radius: 0;
    border-left: 3px solid transparent;
  }
  .file-item:hover {
    background: var(--bg-hover);
    border-left-color: var(--border-default);
  }
  .file-item.conflict {
    color: var(--color-error);
  }
  /* 可点击的冲突文件(按钮化,进入冲突解决并定位) */
  .conflict-clickable {
    width: 100%;
    background: none;
    border: none;
    border-left: 3px solid transparent;
    font: inherit;
  }
  .conflict-clickable:hover {
    background: var(--bg-hover);
    border-left-color: var(--color-error);
  }

  /* ── 主界面冲突 banner(进行中整合 / 未解决冲突) ── */
  .conflict-banner {
    display: flex;
    align-items: center;
    gap: 10px;
    background: var(--danger-bg-soft);
    border: 1px solid rgba(var(--error-rgb), 0.35);
    border-radius: 6px;
    padding: 8px 14px;
    margin: 0 0 10px;
  }
  .cb-icon {
    color: var(--accent-gold);
    font-size: 14px;
    flex-shrink: 0;
  }
  .cb-text {
    flex: 1;
    color: var(--text-secondary);
    font-size: 12px;
  }
  .cb-btn {
    border: none;
    border-radius: 5px;
    padding: 4px 12px;
    font-size: 12px;
    cursor: pointer;
    flex-shrink: 0;
  }
  .cb-resolve {
    background: var(--accent-cyan);
    color: #fff;
  }
  .cb-resolve:hover {
    background: var(--cyan-strong);
  }
  .cb-abort {
    background: rgba(var(--error-rgb), 0.2);
    color: var(--color-error);
  }
  .cb-abort:hover {
    background: rgba(var(--error-rgb), 0.3);
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
    padding: 4px 14px;
  }
  .repo-group .muted {
    padding: 8px 14px;
    margin: 0;
    font-style: italic;
    font-size: 11px;
  }

  /* ═══ ZONES ═══ */
  .zone {
    margin-bottom: 4px;
  }
  .zone-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs, 11px);
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.08em;
    margin: 0;
    padding: 10px 14px 8px;
    position: sticky;
    top: 0;
    background: var(--bg-base);
    z-index: 2;
    border-bottom: 1px solid var(--border-dim);
  }
  .zone-icon {
    font-size: 12px;
    width: 14px;
    text-align: center;
    flex-shrink: 0;
  }
  .zone-badge {
    margin-left: auto;
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 16px;
    font-size: 10px;
    padding: 1px 8px;
    font-weight: 600;
    letter-spacing: 0;
  }
  /* Zone accent colors */
  .zone-unstaged {
    color: var(--accent-gold);
    border-left: 3px solid var(--accent-gold);
  }
  .zone-unstaged .zone-icon {
    color: var(--accent-gold);
  }
  .zone-unstaged .zone-badge {
    color: var(--accent-gold);
    border-color: rgba(var(--gold-rgb), 0.25);
  }

  .zone-staged {
    color: var(--accent-neon);
    border-left: 3px solid var(--accent-neon);
  }
  .zone-staged .zone-icon {
    color: var(--accent-neon);
  }
  .zone-staged .zone-badge {
    color: var(--accent-neon);
    border-color: rgba(var(--neon-rgb), 0.25);
  }

  .zone-conflict {
    color: var(--color-error);
    border-left: 3px solid var(--color-error);
  }
  .zone-conflict .zone-icon {
    color: var(--color-error);
  }
  .zone-conflict .zone-badge {
    color: var(--color-error);
    border-color: rgba(var(--error-rgb), 0.25);
  }

  /* ═══ REPO GROUPS ═══ */
  .repo-group {
    margin: 4px 8px;
    background: var(--bg-surface);
    border: 1px solid var(--border-dim);
    border-radius: var(--radius-md);
    overflow: hidden;
  }
  .repo-group.module {
    margin-left: calc(8px + min(var(--depth), 4) * 14px);
    border-left: 2px solid var(--border-default);
  }
  .repo-grouphead {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    background: var(--bg-void);
    border-bottom: 1px solid var(--border-dim);
  }
  .repo-title {
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-secondary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
    flex: 1;
  }
  .repo-title.main {
    color: var(--accent-cyan);
  }
  .repo-branch {
    font-size: 11px;
    font-weight: 600;
    color: var(--text-primary);
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    flex-shrink: 0;
    max-width: 130px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .repo-branch.detached {
    color: var(--color-error);
    font-style: italic;
  }
  .repo-branch-btn {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    cursor: pointer;
    padding: 2px 6px;
    margin-left: auto;
    flex-shrink: 0;
    min-width: 0;
    transition: all 0.15s;
  }
  .repo-branch-btn:hover {
    background: var(--bg-hover);
    border-color: var(--accent-cyan);
  }
  .tab-branch-btn {
    align-self: center;
    margin-left: 8px;
  }
  .repo-branch-btn::before {
    content: "";
    display: inline-block;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent-cyan);
    flex-shrink: 0;
  }
  .repo-manage {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
    padding: 4px 10px;
    border-bottom: 1px solid var(--border-dim);
  }

  /* ── Changelist 变更集 ── */
  .cl-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px 2px;
  }
  .cl-bar-label {
    font-size: 11px;
    color: var(--text-muted);
  }
  .cl-active-select {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 11px;
    padding: 2px 4px;
    max-width: 160px;
  }
  .cl-add-btn {
    background: transparent;
    border: 1px dashed var(--border-default);
    border-radius: 4px;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 11px;
    padding: 2px 8px;
    transition: all 0.15s;
  }
  .cl-add-btn:hover:not(:disabled) {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .cl-add-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .cl-edit {
    display: flex;
    gap: 6px;
    padding: 2px 10px 6px;
  }
  .cl-edit-input {
    flex: 1;
    background: var(--bg-surface);
    border: 1px solid var(--accent-cyan);
    border-radius: 4px;
    color: var(--text-primary);
    font-size: 12px;
    padding: 4px 8px;
    min-width: 0;
  }
  .cl-edit-ok,
  .cl-edit-cancel {
    background: var(--bg-hover);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 11px;
    padding: 2px 10px;
  }
  .cl-edit-ok {
    color: var(--accent-neon);
    border-color: rgba(var(--neon-rgb), 0.3);
  }
  .cl-group {
    border-top: 1px solid var(--border-dim);
  }
  .cl-group-head {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
  }
  .cl-name {
    font-size: 12px;
    color: var(--text-secondary);
    font-weight: 600;
  }
  .cl-active-tag {
    font-size: 9px;
    color: var(--accent-cyan);
    border: 1px solid rgba(var(--cyan-rgb), 0.3);
    border-radius: 3px;
    padding: 0 4px;
  }
  .cl-count {
    font-size: 10px;
    color: var(--text-muted);
    background: var(--bg-surface);
    border-radius: 8px;
    padding: 0 6px;
  }
  .cl-commit-btn {
    margin-left: auto;
    background: rgba(var(--neon-rgb), 0.1);
    border: 1px solid rgba(var(--neon-rgb), 0.3);
    border-radius: 4px;
    color: var(--accent-neon);
    cursor: pointer;
    font-size: 11px;
    padding: 2px 8px;
  }
  .cl-commit-btn:hover:not(:disabled) {
    background: var(--accent-neon);
    color: #000;
  }
  .cl-commit-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .cl-mini {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 3px;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 11px;
    width: 20px;
    height: 18px;
    padding: 0;
  }
  .cl-mini:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .cl-empty {
    color: var(--text-muted);
    font-size: 11px;
    padding: 2px 10px 6px;
    margin: 0;
  }
  .sub-dot {
    font-size: 8px;
    flex-shrink: 0;
  }
  .sub-clean {
    color: var(--accent-neon);
  }
  .sub-dirty {
    color: var(--accent-gold);
  }
  .sub-detached,
  .sub-unavailable {
    color: var(--color-error);
  }
  .sub-uninitialized {
    color: var(--text-muted);
  }
  .sub-state {
    font-size: 10px;
    color: var(--text-muted);
    margin-left: auto;
    flex-shrink: 0;
  }
  .sub-btn {
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    color: var(--text-secondary);
    cursor: pointer;
    font-size: 10px;
    font-weight: 500;
    padding: 3px 10px;
    line-height: 1.4;
    transition: all 0.15s;
  }
  .sub-btn:hover {
    background: var(--bg-hover);
    color: var(--text-primary);
  }
  .sub-btn:disabled {
    opacity: 0.3;
    cursor: default;
  }
  /* Action-specific accents */
  .sub-btn-update {
    border-color: rgba(var(--neon-rgb), 0.3);
    color: var(--accent-neon);
  }
  .sub-btn-update:hover {
    background: rgba(var(--neon-rgb), 0.12);
    border-color: var(--accent-neon);
  }
  .sub-btn-push {
    border-color: rgba(var(--cyan-rgb), 0.3);
    color: var(--accent-cyan);
  }
  .sub-btn-push:hover {
    background: rgba(var(--cyan-rgb), 0.12);
    border-color: var(--accent-cyan);
  }
  .sub-btn-sync {
    border-color: rgba(var(--purple-rgb), 0.3);
    color: var(--accent-purple);
  }
  .sub-btn-sync:hover {
    background: rgba(var(--purple-rgb), 0.12);
    border-color: var(--accent-purple);
  }
  .sub-btn-stage {
    background: rgba(var(--gold-rgb), 0.14);
    border-color: rgba(var(--gold-rgb), 0.45);
    color: var(--accent-gold);
  }
  .sub-btn-stage:hover {
    background: rgba(var(--gold-rgb), 0.22);
    border-color: var(--accent-gold);
  }
  .sub-btn-unstage {
    border-color: rgba(var(--danger-rgb), 0.3);
    color: var(--color-error);
  }
  .sub-btn-unstage:hover {
    background: rgba(var(--danger-rgb), 0.12);
    border-color: var(--color-error);
  }

  /* ═══ COMMIT AREA ═══ */
  .commit-area {
    flex-shrink: 0;
    border-top: 2px solid var(--border-default);
    background: var(--bg-void);
    padding: var(--commit-py, 12px) var(--commit-px, 14px)
      var(--commit-py, 14px);
    box-shadow: 0 -4px 12px rgba(0, 0, 0, 0.3);
    position: relative;
    z-index: 1;
    transition:
      background 0.3s,
      border-color 0.3s;
  }
  .amend-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--text-secondary);
    margin-bottom: 8px;
    cursor: pointer;
  }
  .commit-targets {
    font-size: 11px;
    color: var(--text-muted);
    margin: 6px 0 0;
    word-break: break-all;
  }
  .commit-area textarea {
    width: 100%;
    box-sizing: border-box;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: var(--radius-md);
    color: var(--text-primary);
    padding: 10px 12px;
    font-family:
      ui-monospace, "JetBrains Mono", SFMono-Regular, Menlo, monospace;
    font-size: 12px;
    resize: vertical;
    margin-top: 6px;
    transition:
      border-color 0.2s,
      box-shadow 0.2s;
  }
  .commit-area textarea:focus {
    outline: none;
    border-color: var(--accent-neon);
    box-shadow: 0 0 0 2px rgba(var(--neon-rgb), 0.1);
  }
  .commit-area textarea:disabled {
    opacity: 0.4;
  }
  .commit-bar {
    margin-top: 6px;
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .push-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-right: auto;
    font-size: 12px;
    color: var(--text-secondary);
    cursor: pointer;
  }
  .btn-commit {
    background: rgba(var(--neon-rgb), 0.1);
    border: 1px solid var(--accent-neon);
    border-radius: var(--radius-md);
    color: var(--accent-neon);
    padding: 6px 18px;
    font-size: 12px;
    font-weight: 600;
    cursor: pointer;
    transition: all 0.2s;
  }
  .btn-commit:hover:not(:disabled) {
    background: var(--accent-neon);
    color: #000;
    box-shadow: var(--glow-neon);
  }
  .btn-commit:disabled {
    opacity: 0.35;
    cursor: default;
  }
  .commit-ok {
    color: var(--accent-neon);
    font-size: 12px;
    margin: 6px 0 0;
    text-shadow: 0 0 4px rgba(var(--neon-rgb), 0.2);
  }

  /* ═══ DIFF VIEW (RIGHT PANEL) ═══ */
  .diff-view {
    flex: 1;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 12px 16px;
    contain: layout paint;
  }
  .placeholder {
    margin-top: 40px;
    text-align: center;
  }
  .diff-empty-card {
    display: inline-flex;
    align-items: center;
    gap: 10px;
  }
  .diff-empty-close {
    padding: 2px 7px;
    font-size: 12px;
    line-height: 1;
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: var(--radius-sm);
    color: var(--text-secondary);
    cursor: pointer;
    transition: all 0.15s;
  }
  .diff-empty-close:hover {
    border-color: var(--color-error);
    color: var(--color-error);
    background: var(--danger-bg-soft);
  }

  .hint {
    color: var(--text-muted);
    font-size: var(--fs-base, 13px);
    text-align: center;
    margin-top: 60px;
  }

  /* ═══ AI COMMIT LIST ═══ */
  .ai-commit-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .btn-ai-all {
    align-self: flex-start;
    background: var(--bg-surface);
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-primary);
    cursor: pointer;
    font-size: var(--fs-sm, 12px);
    padding: 5px 12px;
  }
  .btn-ai-all:hover:not(:disabled) {
    background: var(--bg-hover);
  }
  .ai-commit-row {
    border: 1px solid var(--border-dim);
    border-radius: 4px;
    padding: 6px 8px;
  }
  .ai-row-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 4px;
    font-size: var(--fs-sm, 12px);
    color: var(--text-secondary);
  }
  .ai-gen {
    background: transparent;
    border: 1px solid var(--border-default);
    border-radius: 4px;
    color: var(--text-secondary);
    cursor: pointer;
    font-size: var(--fs-xs, 11px);
    padding: 2px 8px;
  }
  .ai-gen:hover:not(:disabled) {
    color: var(--text-primary);
    border-color: var(--text-muted);
  }
  .ai-err {
    margin: 4px 0 0;
    color: var(--color-error);
    font-size: var(--fs-xs, 11px);
  }
</style>

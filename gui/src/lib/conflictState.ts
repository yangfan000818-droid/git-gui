// 冲突解决窗口与清单页的纯状态逻辑(便于 Vitest 单测,避免与 Svelte 视图耦合)。
import type {
  ConflictFile,
  ConflictKind,
  ConflictState,
  IntegrationKind,
} from "./gitTypes";

export function isContentKind(k: ConflictKind): boolean {
  return k === "BothModified" || k === "AddAdd";
}

// 自动储藏的最后一个文件写入后，仍需完成还原才能清理本次记录。
export function hasPendingConflict(state: ConflictState): boolean {
  return state.kind !== "None" || state.files.length > 0 || !!state.autostash;
}

// Git 的 stage 3 在变基时是正在重放的提交，在自动还原时是本地储藏。
export function localIsTheirs(
  integration: IntegrationKind,
  hasAutostash: boolean,
) {
  return integration === "Rebase" || (integration === "None" && hasAutostash);
}

export function displayConflictKind(
  kind: ConflictKind,
  reversed: boolean,
): ConflictKind {
  if (!reversed) return kind;
  switch (kind) {
    case "ModifyDelete":
      return "DeleteModify";
    case "DeleteModify":
      return "ModifyDelete";
    case "AddedByUs":
      return "AddedByThem";
    case "AddedByThem":
      return "AddedByUs";
    default:
      return kind;
  }
}

// 能否撤销已解决:`checkout -m` 重放合并需要两侧版本都在。
// 单侧修改/删除、仅单侧新增、双方删除类缺版本,git 无从重放。
export function canUndoKind(k: ConflictKind): boolean {
  return (
    k === "BothModified" ||
    k === "AddAdd" ||
    k === "Binary" ||
    k === "Submodule" ||
    k === "Symlink"
  );
}

// 按冲突类型与选边映射后端解决命令。
export function resolveCommandFor(
  kind: ConflictKind,
  side: "yours" | "theirs",
  reversed = false,
): { cmd: string; extra: Record<string, unknown> } {
  const takeOurs = side === "yours" ? !reversed : reversed;
  switch (kind) {
    case "BothModified":
    case "AddAdd":
    case "Binary":
    case "Submodule":
    case "Symlink":
      return {
        cmd: "resolve_conflict_take_side",
        extra: { side: takeOurs ? "Ours" : "Theirs" },
      };
    case "ModifyDelete":
    case "AddedByUs":
      // 仅 stage 2 有文件。
      return {
        cmd: takeOurs ? "resolve_conflict_keep" : "resolve_conflict_remove",
        extra: {},
      };
    case "DeleteModify":
    case "AddedByThem":
      // 仅 stage 3 有文件。
      return {
        cmd: takeOurs ? "resolve_conflict_remove" : "resolve_conflict_keep",
        extra: {},
      };
    case "BothDeleted":
      return { cmd: "resolve_conflict_remove", extra: {} };
  }
}

export type ContinueOutcomeKind =
  | { kind: "resolved" }
  | { kind: "conflicted"; files: string[] }
  | { kind: "stash_restore_conflict"; files: string[] }
  | { kind: "submodule_sync_failed"; error: string };

export function classifyContinueOutcome(r: unknown): ContinueOutcomeKind {
  if (typeof r === "object" && r !== null) {
    if ("Conflicted" in r) {
      const files =
        (r as { Conflicted: { files?: string[] } }).Conflicted.files ?? [];
      return { kind: "conflicted", files };
    }
    if ("StashRestoreConflict" in r) {
      const files =
        (r as { StashRestoreConflict: { files?: string[] } })
          .StashRestoreConflict.files ?? [];
      return { kind: "stash_restore_conflict", files };
    }
    if ("SubmoduleSyncFailed" in r) {
      const error =
        (r as { SubmoduleSyncFailed: { error?: string } }).SubmoduleSyncFailed
          .error ?? "子仓库同步失败";
      return { kind: "submodule_sync_failed", error };
    }
  }
  return { kind: "resolved" };
}

export interface StaleSnapshot {
  kind: IntegrationKind;
  files: ConflictFile[];
  autostashLabel: string | null;
  resolvedPaths: ReadonlySet<string>;
}

// 对比窗口快照与最新仓库冲突态,返回过期提示文案;一致返回空串。
// 排除本窗口自身已解决的 resolvedPaths,避免用户自己解完文件切出去再切回来时误报过期。
export function detectStaleReason(
  current: StaleSnapshot,
  latest: ConflictState,
): string {
  if (latest.kind !== current.kind) {
    if (current.kind !== "None" && latest.kind === "None") {
      return "本次整合已在别处结束(已完成或已放弃),此窗口的内容已过期。";
    }
    return "仓库的整合/冲突状态已变化,请点「刷新」重新载入。";
  }

  const latestLabel = latest.autostash?.label ?? null;
  if (latestLabel !== current.autostashLabel) {
    return "检测到新的暂存/整合上下文,请点「刷新」重新载入。";
  }

  const expectedPending = new Map<string, ConflictKind>();
  for (const f of current.files) {
    if (!current.resolvedPaths.has(f.path)) {
      expectedPending.set(f.path, f.kind);
    }
  }
  const latestMap = new Map<string, ConflictKind>();
  for (const f of latest.files) {
    latestMap.set(f.path, f.kind);
  }

  let added = 0;
  let removed = 0;
  let kindChanged = 0;
  for (const [p, k] of latestMap) {
    const exp = expectedPending.get(p);
    if (exp === undefined) added++;
    else if (exp !== k) kindChanged++;
  }
  for (const p of expectedPending.keys()) {
    if (!latestMap.has(p)) removed++;
  }

  if (added > 0) {
    return `检测到 ${added} 个新的冲突文件(或已解决文件重新冲突),点「刷新」重新载入。`;
  }
  if (removed > 0) {
    return latest.files.length === 0
      ? "所有待解决冲突已在别处处理完,点「刷新」更新状态。"
      : `有 ${removed} 个冲突文件已在别处解决,点「刷新」更新状态。`;
  }
  if (kindChanged > 0) {
    return "部分文件的冲突类型已变化,点「刷新」重新载入。";
  }
  return "";
}

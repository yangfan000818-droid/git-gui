import { invoke } from "@tauri-apps/api/core";
import type { RepoStatus, RepoView, Submodule } from "./gitTypes";
import { buildRepoView, joinPath, repoLabel } from "./repoView";

export interface WorkspaceRoot {
  name: string;
  path: string;
}

export interface Project {
  path: string;
  roots: WorkspaceRoot[];
  warnings: string[];
}

export function isInitialized(repo: RepoView) {
  return repo.subStatus !== "Uninitialized" && repo.subStatus !== "Unavailable";
}

// 每个子模块紧跟所属仓库。展示名包含完整的相对路径,命令使用直接父仓和模块路径。
export async function loadWorkspace(project: Project) {
  const repos: RepoView[] = [];
  const warnings: string[] = [];
  const single = project.roots.length === 0;
  const roots = single
    ? [{ path: project.path, name: repoLabel(project.path) }]
    : project.roots;

  function addRepo(
    path: string,
    label: string,
    snapshot: RepoStatus | null,
    parent: RepoView | null = null,
    sub?: Submodule,
  ) {
    const view = buildRepoView(
      path,
      label,
      single && !parent,
      sub?.path ?? null,
      sub?.status ?? null,
      snapshot?.branch ?? null,
      snapshot?.ahead ?? 0,
      snapshot?.behind ?? 0,
      snapshot?.files ?? [],
      snapshot?.conflicted ?? [],
      snapshot?.integration ?? "None",
      parent,
    );
    repos.push(view);
    if (sub?.warning) warnings.push(label + "：" + sub.warning);
    for (const child of snapshot?.submodules ?? []) {
      const name = view.isMain ? child.path : joinPath(label, child.path);
      addRepo(joinPath(path, child.path), name, child.snapshot, view, child);
    }
  }

  // 顺序与发现结果一致,限制同时启动的 Git 进程数。
  const batchSize = 8;
  for (let i = 0; i < roots.length; i += batchSize) {
    const batch = roots.slice(i, i + batchSize);
    const results = await Promise.allSettled(
      batch.map(({ path }) => invoke<RepoStatus>("repo_status", { path })),
    );
    results.forEach((result, index) => {
      const { path, name } = batch[index];
      if (result.status === "rejected") {
        warnings.push(name + "：" + String(result.reason));
        return;
      }
      addRepo(path, name, result.value);
    });
  }
  if (single && !repos.length) throw new Error(warnings.join("\n"));
  return { repos, warnings };
}

export type UpdateTarget = Pick<
  RepoView,
  "path" | "label" | "subStatus" | "parentPath" | "subRelPath"
>;

export type BranchUpdate =
  | "Initialized"
  | "UpToDate"
  | "SyncedToRecorded"
  | "SkippedNoUpstream"
  | "SkippedDetached"
  | { Updated: { commits: number } }
  | { Conflicted: { repo_path: string } }
  | { StashConflict: { repo_path: string } };

export async function updateTarget(
  target: UpdateTarget,
  options: object,
  opId?: string,
): Promise<BranchUpdate> {
  const op = opId ? { opId } : {};
  if (!target.parentPath) {
    return invoke<BranchUpdate>("update_workspace_root", {
      path: target.path,
      options,
      ...op,
    });
  }
  const args = { path: target.parentPath, subPath: target.subRelPath };
  if (target.subStatus === "Uninitialized") {
    await invoke("repo_submodule_update", { ...args, ...op });
    return "Initialized";
  }
  return invoke<BranchUpdate>("repo_update_submodule_on_branch", {
    ...args,
    options,
    ...op,
  });
}

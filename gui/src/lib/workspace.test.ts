import { expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { RepoStatus } from "./gitTypes";
import { isInitialized, loadWorkspace, updateTarget } from "./workspace";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

it("同名子模块使用各自父仓,未初始化的模块只提供初始化入口", async () => {
  const roots = [
    { name: "admin", path: "/work/admin" },
    { name: "customer", path: "/work/customer" },
  ];
  const empty: RepoStatus = {
    branch: "main",
    upstream: null,
    ahead: 0,
    behind: 0,
    dirty: false,
    integration: "None",
    files: [],
    conflicted: [],
    submodules: [],
  };
  const subPath = "submodules/api";
  const sub = { name: "api", path: subPath, warning: null };
  const rpc = vi.mocked(invoke);
  rpc
    .mockResolvedValueOnce({
      ...empty,
      submodules: [{ ...sub, status: "Clean", snapshot: empty }],
    })
    .mockResolvedValueOnce({
      ...empty,
      submodules: [{ ...sub, status: "Uninitialized", snapshot: null }],
    });
  const { repos } = await loadWorkspace({ path: "/work", roots, warnings: [] });
  expect(rpc).toHaveBeenCalledTimes(2);
  expect(repos.map((repo) => repo.label)).toEqual([
    "admin",
    "admin/submodules/api",
    "customer",
    "customer/submodules/api",
  ]);
  expect(repos.filter(isInitialized).map((repo) => repo.path)).toEqual([
    "/work/admin",
    "/work/admin/submodules/api",
    "/work/customer",
  ]);

  const options = { strategy: "Merge" };
  rpc.mockResolvedValueOnce("UpToDate");
  await updateTarget(repos[1], options);
  expect(rpc).toHaveBeenLastCalledWith("repo_update_submodule_on_branch", {
    path: "/work/admin",
    subPath,
    options,
  });
  await updateTarget(repos[3], options);
  expect(rpc).toHaveBeenLastCalledWith("repo_submodule_update", {
    path: "/work/customer",
    subPath,
  });

  rpc.mockResolvedValueOnce("UpToDate");
  await updateTarget(repos[0], options, "op-root");
  expect(rpc).toHaveBeenLastCalledWith("update_workspace_root", {
    path: "/work/admin",
    options,
    opId: "op-root",
  });

  rpc.mockResolvedValueOnce("UpToDate");
  await updateTarget(repos[1], options, "op-sub");
  expect(rpc).toHaveBeenLastCalledWith("repo_update_submodule_on_branch", {
    path: "/work/admin",
    subPath,
    options,
    opId: "op-sub",
  });

  await updateTarget(repos[3], options, "op-init");
  expect(rpc).toHaveBeenLastCalledWith("repo_submodule_update", {
    path: "/work/customer",
    subPath,
    opId: "op-init",
  });
});

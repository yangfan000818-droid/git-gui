use crate::stash::{self, PopResult, StashRef};
use crate::{CancelToken, Error, Progress, Repo};
use std::path::PathBuf;

/// 整合策略:合并或变基。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum IntegrationStrategy {
    Merge,
    Rebase,
}

/// Update 的可调选项。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
pub struct UpdateOptions {
    pub strategy: IntegrationStrategy,
    /// 整合时忽略纯空白差异,减少伪冲突。
    pub ignore_whitespace: bool,
    /// 同步更新子仓库:fetch 时拉取子仓库远端,整合完成后 checkout 到记录 commit。
    pub recurse_submodules: bool,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        Self {
            strategy: IntegrationStrategy::Merge,
            ignore_whitespace: true,
            recurse_submodules: true,
        }
    }
}

/// Update 状态机的终态。
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum UpdateOutcome {
    /// 已是最新,什么都没做。
    AlreadyUpToDate,
    /// 直接快进了 N 个提交。
    FastForwarded { commits: u32 },
    /// 通过合并/变基整合了 N 个提交。
    Integrated {
        commits: u32,
        strategy: IntegrationStrategy,
    },
    /// 整合产生冲突,停下等人解决;autostash 仍保留(若有)。
    Conflicted {
        files: Vec<PathBuf>,
        autostash: Option<StashRef>,
    },
    /// 整合成功,但 autostash 贴回时冲突。
    StashRestoreConflict { files: Vec<PathBuf> },
    /// 冲突解决后整合完成。
    Resolved,
    /// 主仓库整合成功,但子仓库同步失败(改动已落地,仅子仓库未更新)。
    SubmoduleSyncFailed { error: String },
}

/// 单个子仓库"在当前分支 pull"的结果(对标 WebStorm:更新后留在原分支,不 detach)。
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum SubmoduleUpdate {
    /// 已是最新。
    UpToDate,
    /// 在当前分支上整合了 N 个提交(快进或合并/变基)。
    Updated { commits: u32 },
    /// 子仓处于 detached HEAD:无分支可更新,改为同步到父仓记录的 commit(对标 WebStorm)。
    SyncedToRecorded,
    /// 跳过:子仓当前分支没有 upstream,无拉取目标。
    SkippedNoUpstream,
    /// 独立仓库处于游离 HEAD,保留当前检出。
    SkippedDetached,
    /// pull 产生冲突,停下交前端进 ConflictView 解决;
    /// 携带子仓绝对路径(供 continue/abort 定位)+ 冲突文件 + 保留的 autostash。
    Conflicted {
        repo_path: PathBuf,
        files: Vec<PathBuf>,
        autostash: Option<StashRef>,
    },
    /// 整合成功但 autostash 还原时冲突(工作树有冲突标记,非合并进行中);
    /// 携带子仓绝对路径 + 冲突文件,交前端进 ConflictView 解决(stash 还原模式)。
    StashConflict {
        repo_path: PathBuf,
        files: Vec<PathBuf>,
    },
}

// 发送一个无百分比的阶段进度事件,让前端进度条切到 indeterminate 模式,
// 避免在 fetch 到 100% 后进度条卡住等整合完成。
fn phase(on_progress: &mut dyn FnMut(Progress), name: &str) {
    on_progress(Progress {
        phase: name.to_string(),
        percent: None,
        raw: String::new(),
    });
}

/// 执行完整 Update 流程。
pub(crate) fn execute_update(
    repo: &Repo,
    opts: &UpdateOptions,
    cancel: &CancelToken,
) -> Result<UpdateOutcome, Error> {
    let mut ignore = |_p: Progress| {};
    execute_update_streaming(repo, opts, &mut ignore, cancel)
}

/// 同 [`execute_update`],但 fetch 进度经 `on_progress` 上报(供 UI 进度条)。
pub(crate) fn execute_update_streaming(
    repo: &Repo,
    opts: &UpdateOptions,
    on_progress: &mut dyn FnMut(Progress),
    cancel: &CancelToken,
) -> Result<UpdateOutcome, Error> {
    preflight(repo)?;
    require_upstream(repo)?;
    fetch(repo, on_progress, cancel, opts.recurse_submodules)?;

    phase(on_progress, "正在分析提交");
    let (behind, ahead) = ahead_behind(repo)?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if behind == 0 {
        return Ok(UpdateOutcome::AlreadyUpToDate);
    }

    // ① 脏工作区保护:先 stash。
    let label = stash::autostash_label();
    phase(on_progress, "正在暂存工作区改动");
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let autostash = stash::autostash_push(repo, &label)?;

    // ② 整合:本地无领先提交则快进,否则按策略合并/变基。
    phase(on_progress, "正在整合");
    // 还没启动整合，只需还原本次储藏，不能中止其他进程刚开始的整合。
    if cancel.is_cancelled() {
        return restore_after_failure(repo, autostash, Error::Cancelled);
    }
    let integration = if ahead == 0 {
        fast_forward(repo)
    } else {
        match opts.strategy {
            IntegrationStrategy::Merge => merge(repo, opts.ignore_whitespace),
            IntegrationStrategy::Rebase => rebase(repo, opts.ignore_whitespace),
        }
    };
    // 整合非冲突失败(如 pre-merge-commit hook 拒绝):不能让 `?` 直接抛错,
    // 否则刚 push 的 autostash 会被遗弃在 stash 里(打脸 README「失败不丢改动」)。
    // 先撤销半完成整合 + 还原脏改动,再把原始失败抛回。
    let conflicted = match integration {
        Ok(c) => c,
        Err(cause) => return recover_or_strand(repo, autostash, cause),
    };

    if conflicted {
        stash::record_integration(repo, autostash.as_ref())?;
        // rerere.autoUpdate 会暂存成功重放的文件。以 Git 索引为准，标记宽度可由属性自定义。
        let remaining = crate::conflict::conflicted_files(repo)?;
        if remaining.is_empty() {
            // 全部被 rerere 解决 → 无需人工,直接完成整合。
            return continue_update(repo, autostash, opts.recurse_submodules);
        }
        // 还有真冲突:autostash 保留,交给上层 / UI 处理。
        return Ok(UpdateOutcome::Conflicted {
            files: remaining,
            autostash,
        });
    }

    // ③ 同步子仓库:主仓库整合成功后,把子仓库 checkout 到记录 commit。
    // 失败不阻断:主仓库改动已提交,先还原 autostash,再作为警告返回。
    let submodule_err = if opts.recurse_submodules {
        phase(on_progress, "同步子仓库");
        update_submodules(repo).err()
    } else {
        None
    };

    // ① 还原脏工作区。
    if let Some(stash) = autostash {
        phase(on_progress, "还原工作区改动");
        if let PopResult::Conflict(files) = stash::autostash_pop(repo, &stash)? {
            return Ok(UpdateOutcome::StashRestoreConflict { files });
        }
    }

    if let Some(e) = submodule_err {
        return Ok(UpdateOutcome::SubmoduleSyncFailed {
            error: e.to_string(),
        });
    }

    Ok(if ahead == 0 {
        UpdateOutcome::FastForwarded { commits: behind }
    } else {
        UpdateOutcome::Integrated {
            commits: behind,
            strategy: opts.strategy,
        }
    })
}

/// 冲突解决完毕后,完成整合并还原 autostash。
pub(crate) fn continue_update(
    repo: &Repo,
    autostash: Option<StashRef>,
    recurse_submodules: bool,
) -> Result<UpdateOutcome, Error> {
    let outcome = repo.with_write_lock(|| {
        stash::check_integration(repo, autostash.as_ref())?;
        let remaining = crate::conflict::conflicted_files(repo)?;
        if !remaining.is_empty() {
            // 还有没解决的,原样退回。
            return Ok(Some(UpdateOutcome::Conflicted {
                files: remaining,
                autostash: autostash.clone(),
            }));
        }

        match in_progress(repo)? {
            Some(Integration::Merge) => {
                let out = repo.git_checked(&[
                    "-c",
                    "rerere.enabled=true",
                    "-c",
                    "rerere.autoUpdate=true",
                    "commit",
                    "--no-edit",
                ])?;
                if !out.success {
                    let files = crate::conflict::conflicted_files(repo)?;
                    if !files.is_empty() {
                        return Ok(Some(UpdateOutcome::Conflicted {
                            files,
                            autostash: autostash.clone(),
                        }));
                    }
                    return Err(Error::Git {
                        args: vec!["commit".into(), "--no-edit".into()],
                        code: out.code,
                        stderr: out.stderr,
                    });
                }
            }
            Some(Integration::Rebase) => {
                if let Some(conflicted) = continue_sequencer(repo, "rebase", autostash.clone())? {
                    return Ok(Some(conflicted));
                }
            }
            Some(Integration::CherryPick) => {
                if let Some(conflicted) =
                    continue_sequencer(repo, "cherry-pick", autostash.clone())?
                {
                    return Ok(Some(conflicted));
                }
            }
            Some(Integration::Revert) => {
                if let Some(conflicted) = continue_sequencer(repo, "revert", autostash.clone())? {
                    return Ok(Some(conflicted));
                }
            }
            None => return Ok(Some(UpdateOutcome::Resolved)),
        }
        Ok(None)
    })?;

    if let Some(conflicted) = outcome {
        return Ok(conflicted);
    }

    // 冲突解决后同步子仓库(失败不阻断:整合已提交,作为警告返回)。
    let submodule_err = if recurse_submodules {
        update_submodules(repo).err()
    } else {
        None
    };

    if let Some(stash) = autostash {
        if let PopResult::Conflict(files) = stash::autostash_pop(repo, &stash)? {
            return Ok(UpdateOutcome::StashRestoreConflict { files });
        }
    }
    if let Some(e) = submodule_err {
        return Ok(UpdateOutcome::SubmoduleSyncFailed {
            error: e.to_string(),
        });
    }
    Ok(UpdateOutcome::Resolved)
}

/// 推进 rebase / cherry-pick / revert:遇新冲突返回 `Some(Conflicted)`;
/// 冲突解决后变成空提交(与 HEAD 无差异)时自动 `--skip` 避免卡死。
fn continue_sequencer(
    repo: &Repo,
    cmd: &str,
    autostash: Option<StashRef>,
) -> Result<Option<UpdateOutcome>, Error> {
    // Git 2.54 每次提交后可能后台清理 rerere。它和下一步冲突争用 MERGE_RR.lock，
    // 导致变基未写入 message / stopped-sha。仅在本次序列操作中推迟这项清理。
    let out = repo.git_checked_env(
        &[
            "-c",
            "rerere.enabled=true",
            "-c",
            "rerere.autoUpdate=true",
            "-c",
            "maintenance.rerere-gc.auto=0",
            "-c",
            "core.editor=true",
            cmd,
            "--continue",
        ],
        &[("GIT_EDITOR", "true")],
    )?;
    if out.success {
        return Ok(None);
    }
    let files = crate::conflict::conflicted_files(repo)?;
    if !files.is_empty() {
        return Ok(Some(UpdateOutcome::Conflicted { files, autostash }));
    }
    // 仍在进行中且暂存区相对 HEAD 无净变更 = 冲突解决为空提交,尝试 --skip 收尾/推进。
    if in_progress(repo)?.is_some() && repo.git_checked(&["diff", "--cached", "--quiet"])?.success {
        let skip = repo.git_checked_env(
            &[
                "-c",
                "rerere.enabled=true",
                "-c",
                "rerere.autoUpdate=true",
                "-c",
                "maintenance.rerere-gc.auto=0",
                "-c",
                "core.editor=true",
                cmd,
                "--skip",
            ],
            &[("GIT_EDITOR", "true")],
        )?;
        if skip.success {
            return Ok(None);
        }
        let files = crate::conflict::conflicted_files(repo)?;
        if !files.is_empty() {
            return Ok(Some(UpdateOutcome::Conflicted { files, autostash }));
        }
    }
    Err(Error::Git {
        args: vec![cmd.into(), "--continue".into()],
        code: out.code,
        stderr: out.stderr,
    })
}

/// 完成 stash 还原冲突的解决:校验无残留冲突后丢弃已贴回的 autostash;
/// 改动作为 WIP 留在工作区。仅清理本次已贴回的储藏，部分还原时保留备份。
pub(crate) fn finish_stash_restore(repo: &Repo, autostash: Option<StashRef>) -> Result<(), Error> {
    repo.with_write_lock(|| {
        preflight(repo)?;
        let remaining = crate::conflict::conflicted_files(repo)?;
        if !remaining.is_empty() {
            return Err(Error::Precondition("仍有未解决的冲突文件".into()));
        }
        let stash = match autostash {
            Some(s) => Some(s),
            None => stash::find_autostash(repo, false)?.0,
        };
        if let Some(stash) = stash {
            stash::finish_autostash(repo, &stash, false)?;
        }
        Ok(())
    })
}

/// 放弃 stash 还原:`reset --hard` 回到整合后的状态,**保留 stash**
/// (原始工作区改动不丢,用户可重试)。
pub(crate) fn abort_stash_restore(repo: &Repo) -> Result<(), Error> {
    repo.with_write_lock(|| {
        preflight(repo)?;
        let (stash, _) = stash::find_autostash(repo, false)?;
        if stash.is_none() && crate::conflict::conflicted_files(repo)?.is_empty() {
            return Err(Error::Precondition("还原已结束，请刷新冲突列表".into()));
        }
        repo.git(&["reset", "--hard", "HEAD"])?;
        if let Some(stash) = stash {
            stash::finish_autostash(repo, &stash, true)?;
        }
        Ok(())
    })
}

/// 放弃整合,回到 Update 之前的状态(含还原 autostash)。
pub(crate) fn abort_update(repo: &Repo, autostash: Option<StashRef>) -> Result<(), Error> {
    repo.with_write_lock(|| {
        stash::check_integration(repo, autostash.as_ref())?;
        match in_progress(repo)? {
            Some(Integration::Merge) => {
                repo.git(&["merge", "--abort"])?;
            }
            Some(Integration::Rebase) => {
                repo.git(&["rebase", "--abort"])?;
            }
            Some(Integration::CherryPick) => {
                repo.git(&["cherry-pick", "--abort"])?;
            }
            Some(Integration::Revert) => {
                repo.git(&["revert", "--abort"])?;
            }
            None => return Ok(()),
        }
        // 整合已撤销,贴回脏改动通常是干净的。
        if let Some(stash) = autostash {
            if let PopResult::Conflict(_) = stash::autostash_pop(repo, &stash)? {
                return Err(Error::Precondition(
                    "整合已放弃，还原工作区时发生冲突，请刷新冲突列表".into(),
                ));
            }
        }
        Ok(())
    })
}

/// 未完成整合的恢复信息:待解决冲突文件 + 扫回的 autostash。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PendingConflicts {
    pub files: Vec<PathBuf>,
    pub autostash: Option<StashRef>,
}

/// 进行中的整合类型(供 UI 显示状态条、决定 continue/abort 走法)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum IntegrationKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// 无进行中整合;若此时仍有冲突文件 = stash 还原冲突 / 纯工作区未合并态。
    None,
}

/// 当前仓库的冲突态快照(供主界面发现与重入)。
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ConflictState {
    pub kind: IntegrationKind,
    pub files: Vec<crate::conflict::ConflictFile>,
    pub autostash: Option<StashRef>,
    /// 还原同时遇到索引冲突和其他错误，解决冲突后仍需保留 stash。
    pub restore_warning: Option<String>,
}

/// 进行中的整合类型(无则 `None`)。status 与 conflict_state 共用同一判据。
pub(crate) fn integration_kind(repo: &Repo) -> Result<IntegrationKind, Error> {
    Ok(match in_progress(repo)? {
        Some(Integration::Merge) => IntegrationKind::Merge,
        Some(Integration::Rebase) => IntegrationKind::Rebase,
        Some(Integration::CherryPick) => IntegrationKind::CherryPick,
        Some(Integration::Revert) => IntegrationKind::Revert,
        None => IntegrationKind::None,
    })
}

/// 报告当前冲突态(总是返回;无冲突则 files 空)。供主界面在 refresh 时探测。
pub(crate) fn conflict_state(repo: &Repo) -> Result<ConflictState, Error> {
    let kind = integration_kind(repo)?;
    let files = crate::conflict::classify_conflicts(repo)?;
    let (autostash, restore_warning) = stash::find_autostash(repo, kind != IntegrationKind::None)?;
    Ok(ConflictState {
        kind,
        files,
        autostash,
        restore_warning,
    })
}

/// 检测未完成的整合(中断/崩溃后):有进行中的 merge/rebase + 冲突文件时,
/// 返回冲突文件 + 扫回的 autostash;否则 None。
pub(crate) fn resume(repo: &Repo) -> Result<Option<PendingConflicts>, Error> {
    if in_progress(repo)?.is_none() {
        return Ok(None);
    }
    let files = crate::conflict::conflicted_files(repo)?;
    if files.is_empty() {
        return Ok(None);
    }
    Ok(Some(PendingConflicts {
        files,
        autostash: stash::find_autostash(repo, true)?.0,
    }))
}

// ---- 内部步骤 ----

/// 整合非冲突失败时的收尾:撤销半完成的整合 + 还原 autostash,然后把原始失败抛回。
///
/// hook 在「已合并待提交」处拒绝会留下 MERGE_HEAD,必须先 abort,否则工作区/索引
/// 被合并结果占着,脏改动贴不回来。还原失败(abort 出错 / 贴回冲突)时退而求其次:
/// 点名 stash 的位置用 Precondition 报出来,让用户能手工取回,绝不无声丢改动。
fn recover_or_strand(
    repo: &Repo,
    autostash: Option<StashRef>,
    cause: Error,
) -> Result<UpdateOutcome, Error> {
    match in_progress(repo)? {
        Some(Integration::Merge) => {
            repo.git(&["merge", "--abort"])?;
        }
        Some(Integration::Rebase) => {
            repo.git(&["rebase", "--abort"])?;
        }
        Some(Integration::CherryPick) => {
            repo.git(&["cherry-pick", "--abort"])?;
        }
        Some(Integration::Revert) => {
            repo.git(&["revert", "--abort"])?;
        }
        None => {}
    }

    restore_after_failure(repo, autostash, cause)
}

fn restore_after_failure(
    repo: &Repo,
    autostash: Option<StashRef>,
    cause: Error,
) -> Result<UpdateOutcome, Error> {
    if let Some(stash) = autostash {
        match stash::autostash_pop(repo, &stash) {
            Ok(PopResult::Clean) => {}
            Ok(PopResult::Conflict(_)) | Err(_) => {
                return Err(Error::Precondition(format!(
                    "整合失败且改动未能自动还原,已保留在 stash「{}」,请手动 `git stash pop` 取回",
                    stash.label
                )));
            }
        }
    }

    Err(cause)
}

// 可取消的 fetch:取消 → Err(Cancelled);失败 → Err(Git)。进度经 on_progress 上报,
// 带 --progress 同时给取消轮询留时机点。
fn fetch(
    repo: &Repo,
    on_progress: &mut dyn FnMut(Progress),
    cancel: &CancelToken,
    recurse_submodules: bool,
) -> Result<(), Error> {
    let args = if recurse_submodules {
        vec![
            "fetch",
            "--prune",
            "--progress",
            "--recurse-submodules=on-demand",
        ]
    } else {
        vec!["fetch", "--prune", "--progress"]
    };
    let out = repo.git_streaming(&args, on_progress, cancel)?;
    if out.success {
        Ok(())
    } else {
        Err(Error::Git {
            args: args.into_iter().map(String::from).collect(),
            code: out.code,
            stderr: out.stderr,
        })
    }
}

/// 同步子仓库:checkout 到主仓库记录的 commit,未初始化的先 init。
fn update_submodules(repo: &Repo) -> Result<(), Error> {
    if !repo.workdir().join(".gitmodules").exists() {
        return Ok(());
    }
    repo.git(&["submodule", "update", "--init", "--recursive"])?;
    Ok(())
}

/// 把子仓更新到它当前分支的 upstream,并**留在当前分支**(对标 WebStorm)。
/// 不同于 `git submodule update --remote`(会 detach 到具体 commit):这里把子仓当独立仓库,
/// 在其当前分支上 pull(复用 `execute_update` 的 fetch + 整合 + autostash)。
/// detached 子仓没有分支可留,改为同步到父仓记录的 commit(对标 WebStorm);
/// 无 upstream 的子仓跳过,遇到冲突交给冲突窗口。
pub(crate) fn update_submodule_on_branch(
    main_repo: &Repo,
    sub_path: &std::path::Path,
    opts: &UpdateOptions,
) -> Result<SubmoduleUpdate, Error> {
    update_submodule_on_branch_cancellable(main_repo, sub_path, opts, &CancelToken::default())
}

/// 同 [`update_submodule_on_branch`],但支持经 `cancel` 中止进行中的更新。
pub(crate) fn update_submodule_on_branch_cancellable(
    main_repo: &Repo,
    sub_path: &std::path::Path,
    opts: &UpdateOptions,
    cancel: &CancelToken,
) -> Result<SubmoduleUpdate, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let abs = main_repo.workdir().join(sub_path);
    if !abs.join(".git").try_exists()? {
        return Err(Error::Precondition("子模块尚未初始化，请刷新仓库".into()));
    }
    let sub = Repo::open(&abs)?;
    match update_workspace_root_cancellable(&sub, opts, cancel)? {
        SubmoduleUpdate::SkippedDetached => {
            crate::submodule::update_submodule_cancellable(main_repo, sub_path, cancel)?;
            Ok(SubmoduleUpdate::SyncedToRecorded)
        }
        outcome => Ok(outcome),
    }
}

/// 批量更新里的独立仓库。已暂停的操作交给冲突窗口,避免再次 fetch 或重复整合。
pub(crate) fn update_workspace_root(
    repo: &Repo,
    opts: &UpdateOptions,
) -> Result<SubmoduleUpdate, Error> {
    update_workspace_root_cancellable(repo, opts, &CancelToken::default())
}

/// 同 [`update_workspace_root`],但支持经 `cancel` 中止进行中的更新。
pub(crate) fn update_workspace_root_cancellable(
    repo: &Repo,
    opts: &UpdateOptions,
    cancel: &CancelToken,
) -> Result<SubmoduleUpdate, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let files = crate::conflict::conflicted_files(repo)?;
    if in_progress(repo)?.is_some() {
        return Ok(SubmoduleUpdate::Conflicted {
            repo_path: repo.workdir().to_owned(),
            files,
            autostash: stash::find_autostash(repo, true)?.0,
        });
    }
    if !files.is_empty() || stash::find_autostash(repo, false)?.0.is_some() {
        return Ok(SubmoduleUpdate::StashConflict {
            repo_path: repo.workdir().to_owned(),
            files,
        });
    }
    if !repo.git_checked(&["symbolic-ref", "-q", "HEAD"])?.success {
        return Ok(SubmoduleUpdate::SkippedDetached);
    }
    update_on_branch(repo, opts, cancel)
}

fn update_on_branch(
    sub: &Repo,
    opts: &UpdateOptions,
    cancel: &CancelToken,
) -> Result<SubmoduleUpdate, Error> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    // 当前分支无 upstream → 无拉取目标,跳过。
    let has_upstream = sub
        .git_checked(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?
        .success;
    if !has_upstream {
        return Ok(SubmoduleUpdate::SkippedNoUpstream);
    }

    // 在子仓当前分支上 pull;不再向下递归子模块(避免嵌套子仓又被 detach)。
    let sub_opts = UpdateOptions {
        recurse_submodules: false,
        ..opts.clone()
    };
    match execute_update(sub, &sub_opts, cancel)? {
        UpdateOutcome::AlreadyUpToDate => Ok(SubmoduleUpdate::UpToDate),
        UpdateOutcome::FastForwarded { commits } => Ok(SubmoduleUpdate::Updated { commits }),
        UpdateOutcome::Integrated { commits, .. } => Ok(SubmoduleUpdate::Updated { commits }),
        UpdateOutcome::Resolved => Ok(SubmoduleUpdate::Updated { commits: 0 }),
        // 冲突:停下,把子仓路径 + 冲突文件 + autostash 交回前端进 ConflictView 解决。
        UpdateOutcome::Conflicted { files, autostash } => Ok(SubmoduleUpdate::Conflicted {
            repo_path: sub.workdir().to_owned(),
            files,
            autostash,
        }),
        UpdateOutcome::StashRestoreConflict { files } => Ok(SubmoduleUpdate::StashConflict {
            repo_path: sub.workdir().to_owned(),
            files,
        }),
        // 子仓的子仓同步失败:本层已 recurse_submodules=false,不会走到;兜底当作已更新。
        UpdateOutcome::SubmoduleSyncFailed { .. } => Ok(SubmoduleUpdate::Updated { commits: 0 }),
    }
}

enum Integration {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

fn git_dir(repo: &Repo) -> Result<PathBuf, Error> {
    let gd = PathBuf::from(repo.git(&["rev-parse", "--git-dir"])?.trim());
    Ok(if gd.is_absolute() {
        gd
    } else {
        repo.workdir().join(gd)
    })
}

/// 是否有正在进行的变基(供交互式变基判断"暂停中还是已结束")。
pub(crate) fn rebase_in_progress(repo: &Repo) -> Result<bool, Error> {
    Ok(matches!(in_progress(repo)?, Some(Integration::Rebase)))
}

// 是否有正在进行的 merge / rebase / cherry-pick / revert。
fn in_progress(repo: &Repo) -> Result<Option<Integration>, Error> {
    let base = git_dir(repo)?;
    if base.join("MERGE_HEAD").exists() {
        Ok(Some(Integration::Merge))
    } else if base.join("rebase-merge").exists() || base.join("rebase-apply").exists() {
        Ok(Some(Integration::Rebase))
    } else if base.join("CHERRY_PICK_HEAD").exists() {
        Ok(Some(Integration::CherryPick))
    } else if base.join("REVERT_HEAD").exists() {
        Ok(Some(Integration::Revert))
    } else {
        Ok(None)
    }
}

// 预检:不能有正在进行的 merge / rebase(防止重入)。
pub(crate) fn preflight(repo: &Repo) -> Result<(), Error> {
    if let Some(kind) = in_progress(repo)? {
        let what = match kind {
            Integration::Merge => "合并",
            Integration::Rebase => "变基",
            Integration::CherryPick => "拣选",
            Integration::Revert => "回退",
        };
        return Err(Error::Precondition(format!(
            "已有{what}进行中,请先解决或 abort"
        )));
    }
    Ok(())
}

fn require_upstream(repo: &Repo) -> Result<String, Error> {
    let up = repo.git_checked(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])?;
    if up.success {
        Ok(up.stdout.trim().to_string())
    } else {
        Err(Error::Precondition("当前分支没有设置 upstream".into()))
    }
}

/// Cherry-pick 一个提交到当前分支。
pub(crate) fn cherry_pick(repo: &Repo, sha: &str) -> Result<UpdateOutcome, Error> {
    preflight(repo)?;

    let result = repo.git_checked(&["cherry-pick", sha])?;
    if !result.success {
        let files = crate::conflict::conflicted_files(repo)?;
        if !files.is_empty() {
            return Ok(UpdateOutcome::Conflicted {
                files,
                autostash: None,
            });
        }
        return Err(Error::Git {
            args: vec!["cherry-pick".into(), sha.into()],
            code: result.code,
            stderr: result.stderr,
        });
    }

    Ok(UpdateOutcome::Resolved)
}

/// Revert 一个提交(生成反向提交)。
pub(crate) fn revert(repo: &Repo, sha: &str) -> Result<UpdateOutcome, Error> {
    preflight(repo)?;

    let result = repo.git_checked(&["revert", "--no-edit", sha])?;
    if !result.success {
        let files = crate::conflict::conflicted_files(repo)?;
        if !files.is_empty() {
            return Ok(UpdateOutcome::Conflicted {
                files,
                autostash: None,
            });
        }
        return Err(Error::Git {
            args: vec!["revert".into(), "--no-edit".into(), sha.into()],
            code: result.code,
            stderr: result.stderr,
        });
    }

    Ok(UpdateOutcome::Resolved)
}

fn ahead_behind(repo: &Repo) -> Result<(u32, u32), Error> {
    let counts = repo.git(&["rev-list", "--left-right", "--count", "@{u}...HEAD"])?;
    let mut it = counts.split_whitespace();
    match (
        it.next().and_then(|x| x.parse().ok()),
        it.next().and_then(|x| x.parse().ok()),
    ) {
        (Some(b), Some(a)) => Ok((b, a)),
        _ => Err(Error::Parse(format!(
            "rev-list --count 输出异常: {counts:?}"
        ))),
    }
}

// 返回 Ok(true)=产生冲突,Ok(false)=干净完成。
fn fast_forward(repo: &Repo) -> Result<bool, Error> {
    let out = repo.git_checked(&["merge", "--ff-only", "@{u}"])?;
    if out.success {
        Ok(false)
    } else {
        // ff-only 不会冲突:要么成功,要么因不能快进而失败。
        Err(Error::Git {
            args: vec!["merge".into(), "--ff-only".into(), "@{u}".into()],
            code: out.code,
            stderr: out.stderr,
        })
    }
}

fn merge(repo: &Repo, ignore_whitespace: bool) -> Result<bool, Error> {
    // -c merge.conflictStyle=zdiff3:让冲突标记带上 base 段,供魔法棒判断。
    let mut args = vec![
        "-c",
        "rerere.enabled=true",
        "-c",
        "rerere.autoUpdate=true",
        "-c",
        "merge.conflictStyle=zdiff3",
        "merge",
        "--no-edit",
    ];
    if ignore_whitespace {
        args.push("-Xignore-space-change"); // ④ 整合阶段就消解空白伪冲突
    }
    args.push("@{u}");
    let out = repo.git_checked(&args)?;
    finish_integration(repo, out, &args)
}

fn rebase(repo: &Repo, ignore_whitespace: bool) -> Result<bool, Error> {
    let mut args = vec![
        "-c",
        "rerere.enabled=true",
        "-c",
        "rerere.autoUpdate=true",
        "-c",
        "maintenance.rerere-gc.auto=0",
        "-c",
        "merge.conflictStyle=zdiff3",
        "rebase",
    ];
    if ignore_whitespace {
        args.push("-Xignore-space-change"); // 与 merge 一致:消解空白伪冲突
    }
    args.push("@{u}");
    let out = repo.git_checked(&args)?;
    finish_integration(repo, out, &args)
}

// ── 分支间合并/变基(对标 WebStorm "Merge into current" / "Rebase current onto") ──

fn merge_into(
    repo: &Repo,
    branch: &str,
    ignore_whitespace: bool,
    no_ff: bool,
) -> Result<bool, Error> {
    let mut args = vec![
        "-c",
        "rerere.enabled=true",
        "-c",
        "rerere.autoUpdate=true",
        "-c",
        "merge.conflictStyle=zdiff3",
        "merge",
        "--no-edit",
    ];
    if no_ff {
        args.push("--no-ff");
    }
    if ignore_whitespace {
        args.push("-Xignore-space-change");
    }
    args.push(branch);
    let out = repo.git_checked(&args)?;
    finish_integration(repo, out, &args)
}

fn rebase_onto(repo: &Repo, branch: &str, ignore_whitespace: bool) -> Result<bool, Error> {
    let mut args = vec![
        "-c",
        "rerere.enabled=true",
        "-c",
        "rerere.autoUpdate=true",
        "-c",
        "maintenance.rerere-gc.auto=0",
        "-c",
        "merge.conflictStyle=zdiff3",
        "rebase",
    ];
    if ignore_whitespace {
        args.push("-Xignore-space-change");
    }
    args.push(branch);
    let out = repo.git_checked(&args)?;
    finish_integration(repo, out, &args)
}

/// 把另一个分支合并到当前分支(对标 WebStorm "Merge into current")。
/// 脏工作区自动 stash → merge → restore;冲突进 ConflictView 解决。
pub(crate) fn merge_branch(
    repo: &Repo,
    branch: &str,
    opts: &UpdateOptions,
) -> Result<UpdateOutcome, Error> {
    merge_branch_with_mode(repo, branch, opts, false)
}

/// 同 [`merge_branch`],但可指定 `no_ff=true` 在可快进时仍生成合并提交。
pub(crate) fn merge_branch_with_mode(
    repo: &Repo,
    branch: &str,
    opts: &UpdateOptions,
    no_ff: bool,
) -> Result<UpdateOutcome, Error> {
    preflight(repo)?;
    let autostash = autostash_snapshot(repo)?;
    integrate_branch(repo, branch, opts, autostash, false, no_ff)
}

/// 把当前分支变基到另一个分支上(对标 WebStorm "Rebase current onto")。
pub(crate) fn rebase_branch(
    repo: &Repo,
    branch: &str,
    opts: &UpdateOptions,
) -> Result<UpdateOutcome, Error> {
    preflight(repo)?;
    let autostash = autostash_snapshot(repo)?;
    integrate_branch(repo, branch, opts, autostash, true, false)
}

fn autostash_snapshot(repo: &Repo) -> Result<Option<StashRef>, Error> {
    let dirty = !repo.git(&["status", "--porcelain"])?.trim().is_empty();
    if dirty {
        let label = stash::autostash_label();
        stash::autostash_push(repo, &label)
    } else {
        Ok(None)
    }
}

fn restore_branch_autostash(
    repo: &Repo,
    autostash: Option<StashRef>,
) -> Result<Option<UpdateOutcome>, Error> {
    if let Some(stash) = autostash {
        if let PopResult::Conflict(files) = stash::autostash_pop(repo, &stash)? {
            return Ok(Some(UpdateOutcome::StashRestoreConflict { files }));
        }
    }
    Ok(None)
}

fn integrate_branch(
    repo: &Repo,
    branch: &str,
    opts: &UpdateOptions,
    autostash: Option<StashRef>,
    rebase: bool,
    no_ff: bool,
) -> Result<UpdateOutcome, Error> {
    let before_head = match repo.git(&["rev-parse", "HEAD"]) {
        Ok(out) => out.trim().to_string(),
        Err(cause) => return restore_after_failure(repo, autostash, cause),
    };
    let mut branch_tip: Option<String> = None;
    // 合并模式且未强制 --no-ff 时,分支已是 HEAD 的祖先 → 无需整合。
    if !rebase && !no_ff {
        let ancestor = match repo.git_checked(&["merge-base", "--is-ancestor", branch, "HEAD"]) {
            Ok(out) => out,
            Err(cause) => return restore_after_failure(repo, autostash, cause),
        };
        if ancestor.success {
            if let Some(outcome) = restore_branch_autostash(repo, autostash)? {
                return Ok(outcome);
            }
            return Ok(UpdateOutcome::AlreadyUpToDate);
        }
        // 记录目标分支 tip,避免快进到合并提交 tip 时按父提交数误判为 Integrated。
        branch_tip = repo
            .git_checked(&["rev-parse", "--verify", branch])
            .ok()
            .filter(|o| o.success)
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let integration = if rebase {
        rebase_onto(repo, branch, opts.ignore_whitespace)
    } else {
        merge_into(repo, branch, opts.ignore_whitespace, no_ff)
    };
    let conflicted = match integration {
        Ok(conflicted) => conflicted,
        Err(cause) => return recover_or_strand(repo, autostash, cause),
    };
    if conflicted {
        stash::record_integration(repo, autostash.as_ref())?;
        let files = crate::conflict::conflicted_files(repo)?;
        if files.is_empty() {
            return continue_update(repo, autostash, false);
        }
        return Ok(UpdateOutcome::Conflicted { files, autostash });
    }
    // autostash 还原冲突优先返回。
    if let Some(outcome) = restore_branch_autostash(repo, autostash)? {
        return Ok(outcome);
    }
    let after_head = repo.git(&["rev-parse", "HEAD"])?.trim().to_string();
    if after_head == before_head {
        return Ok(UpdateOutcome::AlreadyUpToDate);
    }
    let count_text = repo.git(&[
        "rev-list",
        "--count",
        &format!("{before_head}..{after_head}"),
    ])?;
    let commits: u32 = count_text.trim().parse().unwrap_or(0);
    if rebase {
        return Ok(UpdateOutcome::Integrated {
            commits,
            strategy: IntegrationStrategy::Rebase,
        });
    }
    if branch_tip.as_deref() == Some(after_head.as_str()) {
        return Ok(UpdateOutcome::FastForwarded { commits });
    }
    let parents = repo.git(&["rev-list", "--parents", "-n", "1", "HEAD"])?;
    // 输出首列为 commit 自身,后续为父提交;父数 >= 2 即合并提交。
    if parents.split_whitespace().count() > 2 {
        Ok(UpdateOutcome::Integrated {
            commits,
            strategy: IntegrationStrategy::Merge,
        })
    } else {
        Ok(UpdateOutcome::FastForwarded { commits })
    }
}

// 整合命令收尾:成功=false,有冲突文件(或 rerere.autoUpdate 已自动暂存)=true,否则视为真失败=Err。
fn finish_integration(repo: &Repo, out: crate::git::Output, args: &[&str]) -> Result<bool, Error> {
    if out.success {
        Ok(false)
    } else if !crate::conflict::conflicted_files(repo)?.is_empty()
        || (in_progress(repo)?.is_some() && git_dir(repo)?.join("MERGE_RR").exists())
    {
        Ok(true)
    } else {
        Err(Error::Git {
            args: args.iter().map(|s| s.to_string()).collect(),
            code: out.code,
            stderr: out.stderr,
        })
    }
}

use crate::cli::{NonFfMode, PathArg, PushAllArgs, PushArgs, UpdateAllArgs, UpdateArgs};
use crate::settings::CliSettings;
use crate::ui::{self, ProgressPrinter};
use gitcore::{
    discover_project, load_workspace, CancelToken, ConflictState, IntegrationKind,
    IntegrationStrategy, PushOutcome, Repo, SubmoduleStatus, SubmoduleUpdate, UpdateOptions,
    UpdateOutcome, WorkspaceRepo,
};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERR: i32 = 1;
pub const EXIT_CONFLICT: i32 = 2;

fn build_update_options(
    strategy: Option<IntegrationStrategy>,
    ignore_whitespace: Option<bool>,
    recurse_submodules: bool,
    settings: CliSettings,
) -> UpdateOptions {
    UpdateOptions {
        strategy: strategy.unwrap_or(settings.update_strategy),
        ignore_whitespace: ignore_whitespace.unwrap_or(settings.ignore_whitespace),
        recurse_submodules,
    }
}

fn strategy_label(strategy: IntegrationStrategy) -> &'static str {
    match strategy {
        IntegrationStrategy::Merge => "合并",
        IntegrationStrategy::Rebase => "变基",
    }
}

fn resolve_non_ff_mode(flag: Option<NonFfMode>, yes: bool, silent_update: bool) -> NonFfMode {
    match flag {
        Some(NonFfMode::Ask) if yes => NonFfMode::Auto,
        Some(mode) => mode,
        None if yes || silent_update => NonFfMode::Auto,
        None => NonFfMode::Ask,
    }
}

fn open_single_repo(path: &Path, batch_cmd: &str) -> Result<Repo, String> {
    let project = discover_project(path).map_err(|e| e.to_string())?;
    if !project.roots.is_empty() {
        return Err(format!(
            "当前目录包含多个仓库，请指定单个仓库路径，或运行 `gs {batch_cmd}` 批量操作。"
        ));
    }
    Repo::open(&project.path).map_err(|e| e.to_string())
}

fn check_existing_conflict(repo: &Repo) -> Result<Option<ConflictState>, gitcore::Error> {
    let state = repo.conflict_state()?;
    if state.kind != IntegrationKind::None || !state.files.is_empty() {
        Ok(Some(state))
    } else {
        Ok(None)
    }
}

fn print_existing_conflict(repo_path: &Path, state: &ConflictState, hint_rerun_all: bool) {
    let files: Vec<PathBuf> = state.files.iter().map(|f| f.path.clone()).collect();
    if state.kind == IntegrationKind::None {
        ui::print_stash_conflict(repo_path, &files, hint_rerun_all);
    } else {
        ui::print_conflict(repo_path, &files, state.autostash.as_ref(), hint_rerun_all);
    }
}

fn print_workspace_warnings(project_warnings: &[String], load_warnings: &[String]) {
    for w in project_warnings.iter().chain(load_warnings.iter()) {
        ui::warn(w);
    }
}

fn handle_update_outcome(
    label: Option<&str>,
    repo_path: &Path,
    outcome: UpdateOutcome,
    hint_rerun_all: bool,
) -> i32 {
    let prefix = label.map(|l| format!("{l}：")).unwrap_or_default();
    match outcome {
        UpdateOutcome::AlreadyUpToDate => {
            ui::ok(&format!("{prefix}已是最新，无需更新"));
            EXIT_OK
        }
        UpdateOutcome::FastForwarded { commits } => {
            ui::ok(&format!("{prefix}已快进 {commits} 个提交"));
            EXIT_OK
        }
        UpdateOutcome::Integrated { commits, strategy } => {
            ui::ok(&format!(
                "{prefix}已通过{}整合 {commits} 个提交",
                strategy_label(strategy)
            ));
            EXIT_OK
        }
        UpdateOutcome::Resolved => {
            ui::ok(&format!("{prefix}冲突已解决，整合完成"));
            EXIT_OK
        }
        UpdateOutcome::Conflicted { files, autostash } => {
            ui::print_conflict(repo_path, &files, autostash.as_ref(), hint_rerun_all);
            EXIT_CONFLICT
        }
        UpdateOutcome::StashRestoreConflict { files } => {
            ui::print_stash_conflict(repo_path, &files, hint_rerun_all);
            EXIT_CONFLICT
        }
        UpdateOutcome::SubmoduleSyncFailed { error } => {
            ui::err(&format!("{prefix}主仓库已更新，但子仓库同步失败：{error}"));
            EXIT_ERR
        }
    }
}

fn execute_repo_update(repo: &Repo, opts: &UpdateOptions) -> Result<UpdateOutcome, gitcore::Error> {
    let cancel = CancelToken::default();
    let mut progress = ProgressPrinter::new();
    let res = repo.execute_update_streaming(opts, &mut |p| progress.update(p), &cancel);
    progress.finish();
    res
}

fn execute_repo_push(repo: &Repo, force_with_lease: bool) -> Result<PushOutcome, gitcore::Error> {
    let cancel = CancelToken::default();
    let mut progress = ProgressPrinter::new();
    let res = repo.push_streaming(force_with_lease, &mut |p| progress.update(p), &cancel);
    progress.finish();
    res
}

fn update_target_repo(
    target: &WorkspaceRepo,
    opts: &UpdateOptions,
) -> Result<Option<SubmoduleUpdate>, gitcore::Error> {
    if let (Some(parent), Some(rel)) = (&target.parent_path, &target.sub_rel_path) {
        let parent_repo = Repo::open(parent)?;
        if target.sub_status == Some(SubmoduleStatus::Uninitialized) {
            parent_repo.submodule_update(rel)?;
            return Ok(None);
        }
        return parent_repo.update_submodule_on_branch(rel, opts).map(Some);
    }
    Repo::open(&target.path)?
        .update_workspace_root(opts)
        .map(Some)
}

pub fn run_update(args: &UpdateArgs, settings: CliSettings) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let repo = match open_single_repo(&args.path, "update-all") {
        Ok(r) => r,
        Err(e) => {
            ui::err(&e);
            return EXIT_ERR;
        }
    };
    match check_existing_conflict(&repo) {
        Ok(Some(state)) => {
            print_existing_conflict(repo.workdir(), &state, false);
            return EXIT_CONFLICT;
        }
        Err(e) => {
            ui::err(&e.to_string());
            return EXIT_ERR;
        }
        Ok(None) => {}
    }
    let opts = build_update_options(
        args.strategy,
        args.ignore_whitespace,
        args.recurse_submodules,
        settings,
    );
    match execute_repo_update(&repo, &opts) {
        Ok(outcome) => handle_update_outcome(None, repo.workdir(), outcome, false),
        Err(e) => {
            ui::err(&format!("更新失败：{e}"));
            EXIT_ERR
        }
    }
}

pub fn run_update_all(args: &UpdateAllArgs, settings: CliSettings) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let ws = match load_workspace(&args.path) {
        Ok(w) => w,
        Err(e) => {
            ui::err(&e.to_string());
            return EXIT_ERR;
        }
    };
    print_workspace_warnings(&ws.project.warnings, &ws.warnings);
    if ws.repos.is_empty() {
        ui::warn("未发现可用仓库");
        return EXIT_OK;
    }

    let opts = build_update_options(args.strategy, args.ignore_whitespace, false, settings);
    let mut has_error = false;
    let mut total = 0usize;
    let mut ok_count = 0usize;
    let mut warn_count = 0usize;
    let mut err_count = 0usize;

    let targets: &[WorkspaceRepo] = if ws.is_workspace() {
        &ws.repos
    } else {
        let main = &ws.repos[0];
        total += 1;
        let main_repo = match Repo::open(&main.path) {
            Ok(r) => r,
            Err(e) => {
                ui::err(&format!("{}：打开失败：{e}", main.label));
                return EXIT_ERR;
            }
        };
        match check_existing_conflict(&main_repo) {
            Ok(Some(state)) => {
                print_existing_conflict(main_repo.workdir(), &state, ws.repos.len() > 1);
                return EXIT_CONFLICT;
            }
            Err(e) => {
                ui::err(&format!("{}：检查冲突状态失败：{e}", main.label));
                return EXIT_ERR;
            }
            Ok(None) => {}
        }
        match execute_repo_update(&main_repo, &opts) {
            Ok(outcome) => {
                let code = handle_update_outcome(
                    Some(&main.label),
                    main_repo.workdir(),
                    outcome,
                    ws.repos.len() > 1,
                );
                if code == EXIT_CONFLICT {
                    return EXIT_CONFLICT;
                }
                if code != EXIT_OK {
                    has_error = true;
                    err_count += 1;
                } else {
                    ok_count += 1;
                }
            }
            Err(e) => {
                ui::err(&format!("{}：更新失败：{e}", main.label));
                has_error = true;
                err_count += 1;
            }
        }
        &ws.repos[1..]
    };

    for target in targets.iter().filter(|r| r.is_available()) {
        total += 1;
        match update_target_repo(target, &opts) {
            Ok(None) => {
                ui::ok(&format!("{}：已初始化", target.label));
                ok_count += 1;
            }
            Ok(Some(SubmoduleUpdate::UpToDate)) => {
                ui::ok(&format!("{}：已是最新", target.label));
                ok_count += 1;
            }
            Ok(Some(SubmoduleUpdate::Updated { commits })) => {
                ui::ok(&format!("{}：已更新 {commits} 个提交", target.label));
                ok_count += 1;
            }
            Ok(Some(SubmoduleUpdate::SyncedToRecorded)) => {
                ui::ok(&format!("{}：已同步到记录提交", target.label));
                ok_count += 1;
            }
            Ok(Some(SubmoduleUpdate::SkippedNoUpstream)) => {
                ui::warn(&format!("{}：跳过（无上游分支）", target.label));
                warn_count += 1;
            }
            Ok(Some(SubmoduleUpdate::SkippedDetached)) => {
                ui::warn(&format!("{}：跳过（游离 HEAD）", target.label));
                warn_count += 1;
            }
            Ok(Some(SubmoduleUpdate::Conflicted {
                repo_path,
                files,
                autostash,
            })) => {
                ui::print_conflict(&repo_path, &files, autostash.as_ref(), true);
                return EXIT_CONFLICT;
            }
            Ok(Some(SubmoduleUpdate::StashConflict { repo_path, files })) => {
                ui::print_stash_conflict(&repo_path, &files, true);
                return EXIT_CONFLICT;
            }
            Err(e) => {
                ui::err(&format!("{}：更新失败：{e}", target.label));
                has_error = true;
                err_count += 1;
            }
        }
    }

    if total > 1 {
        let mut summary = format!("汇总：{ok_count} 个成功");
        if warn_count > 0 {
            summary.push_str(&format!("，{warn_count} 个跳过"));
        }
        if err_count > 0 {
            summary.push_str(&format!("，{err_count} 个失败"));
        }
        ui::info(&summary);
    }

    if has_error {
        EXIT_ERR
    } else {
        EXIT_OK
    }
}

pub fn run_push(args: &PushArgs, settings: CliSettings) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let repo = match open_single_repo(&args.path, "push-all") {
        Ok(r) => r,
        Err(e) => {
            ui::err(&e);
            return EXIT_ERR;
        }
    };

    if args.dry_run {
        return run_push_preview(&repo);
    }

    if args.force_with_lease {
        let preview = match repo.push_preview() {
            Ok(p) => p,
            Err(e) => {
                ui::err(&format!("读取推送预览失败：{e}"));
                return EXIT_ERR;
            }
        };
        let Some(upstream) = preview.upstream else {
            ui::warn("当前分支没有 upstream，无法推送");
            return EXIT_ERR;
        };
        if !args.yes {
            if !std::io::stdin().is_terminal() {
                ui::err("非交互终端下拒绝执行强制推送，请显式添加 --yes 确认。");
                return EXIT_ERR;
            }
            let prompt = if preview.remote_ahead.is_empty() {
                format!("确定使用 --force-with-lease 覆盖 {upstream}？")
            } else {
                format!(
                    "确定使用 --force-with-lease 覆盖 {upstream} 上的 {} 个远端提交？",
                    preview.remote_ahead.len()
                )
            };
            match ui::confirm(&prompt, false) {
                Ok(true) => {}
                Ok(false) => {
                    ui::info("已取消强制推送");
                    return EXIT_ERR;
                }
                Err(e) => {
                    ui::err(&format!("读取确认输入失败：{e}"));
                    return EXIT_ERR;
                }
            }
        }
        return match execute_repo_push(&repo, true) {
            Ok(PushOutcome::Success) => {
                ui::ok("强制推送成功");
                EXIT_OK
            }
            Ok(PushOutcome::NoUpstream) => {
                ui::warn("当前分支没有 upstream，无法推送");
                EXIT_ERR
            }
            Ok(PushOutcome::NonFastForward) => {
                ui::err("强制推送被拒：远端在你拉取后又有新提交（--force-with-lease 保护），请先更新再推送。");
                EXIT_ERR
            }
            Err(e) => {
                ui::err(&format!("推送失败：{e}"));
                EXIT_ERR
            }
        };
    }

    let opts = build_update_options(args.strategy, args.ignore_whitespace, false, settings);
    let non_ff_mode = resolve_non_ff_mode(args.non_ff_mode, args.yes, settings.silent_update);

    match execute_repo_push(&repo, false) {
        Ok(PushOutcome::Success) => {
            ui::ok("推送成功");
            EXIT_OK
        }
        Ok(PushOutcome::NoUpstream) => {
            ui::warn("当前分支没有 upstream，无法推送");
            EXIT_ERR
        }
        Ok(PushOutcome::NonFastForward) => match non_ff_mode {
            NonFfMode::Never => {
                ui::err("推送被拒：远端领先。请先运行 `gs update` 后再推送。");
                EXIT_ERR
            }
            NonFfMode::Ask => {
                if !std::io::stdin().is_terminal() {
                    ui::err("推送被拒：远端领先（当前为非交互终端，未自动更新）。可加 --auto-update 自动更新后推送。");
                    return EXIT_ERR;
                }
                let prompt = format!(
                    "远端领先，按策略「{}」更新后推送？",
                    strategy_label(opts.strategy)
                );
                match ui::confirm(&prompt, true) {
                    Ok(true) => update_then_push_single(&repo, None, &opts),
                    Ok(false) => {
                        ui::info("已取消更新后推送");
                        EXIT_ERR
                    }
                    Err(e) => {
                        ui::err(&format!("读取确认输入失败：{e}"));
                        EXIT_ERR
                    }
                }
            }
            NonFfMode::Auto => update_then_push_single(&repo, None, &opts),
        },
        Err(e) => {
            ui::err(&format!("推送失败：{e}"));
            EXIT_ERR
        }
    }
}

fn run_push_preview(repo: &Repo) -> i32 {
    let preview = match repo.push_preview() {
        Ok(p) => p,
        Err(e) => {
            ui::err(&format!("读取推送预览失败：{e}"));
            return EXIT_ERR;
        }
    };
    let Some(upstream) = preview.upstream else {
        ui::warn("当前分支没有 upstream，无法推送");
        return EXIT_ERR;
    };
    ui::info(&format!("推送目标：{upstream}"));
    if preview.commits.is_empty() {
        ui::info("没有待推送的提交（本地与远端一致）。");
    } else {
        ui::info(&format!("待推送提交（{} 个）：", preview.commits.len()));
        for c in &preview.commits {
            ui::info(&format!("  {} {} ({})", c.sha, c.message, c.author));
        }
    }
    if !preview.remote_ahead.is_empty() {
        ui::warn(&format!(
            "远端领先 {} 个提交（普通推送将被拒）：",
            preview.remote_ahead.len()
        ));
        for c in &preview.remote_ahead {
            ui::info(&format!("  {} {} ({})", c.sha, c.message, c.author));
        }
    }
    EXIT_OK
}

fn update_then_push_single(repo: &Repo, label: Option<&str>, opts: &UpdateOptions) -> i32 {
    let prefix = label.map(|l| format!("{l}：")).unwrap_or_default();
    match check_existing_conflict(repo) {
        Ok(Some(state)) => {
            print_existing_conflict(repo.workdir(), &state, false);
            return EXIT_CONFLICT;
        }
        Err(e) => {
            ui::err(&format!("{prefix}检查冲突状态失败：{e}"));
            return EXIT_ERR;
        }
        Ok(None) => {}
    }

    let outcome = match execute_repo_update(repo, opts) {
        Ok(o) => o,
        Err(e) => {
            ui::err(&format!("{prefix}更新失败：{e}"));
            return EXIT_ERR;
        }
    };

    match outcome {
        UpdateOutcome::Conflicted { files, autostash } => {
            ui::print_conflict(repo.workdir(), &files, autostash.as_ref(), false);
            return EXIT_CONFLICT;
        }
        UpdateOutcome::StashRestoreConflict { files } => {
            ui::print_stash_conflict(repo.workdir(), &files, false);
            return EXIT_CONFLICT;
        }
        UpdateOutcome::SubmoduleSyncFailed { error } => {
            ui::err(&format!(
                "{prefix}更新完成但子仓库同步失败，已中止推送：{error}"
            ));
            return EXIT_ERR;
        }
        _ => {}
    }

    match execute_repo_push(repo, false) {
        Ok(PushOutcome::Success) => {
            ui::ok(&format!("{prefix}更新后推送成功"));
            EXIT_OK
        }
        Ok(PushOutcome::NoUpstream) => {
            ui::warn(&format!("{prefix}更新成功，但无 upstream 未推送"));
            EXIT_ERR
        }
        Ok(PushOutcome::NonFastForward) => {
            ui::err(&format!("{prefix}更新成功，但推送时远端再次领先"));
            EXIT_ERR
        }
        Err(e) => {
            ui::err(&format!("{prefix}更新成功，但推送失败：{e}"));
            EXIT_ERR
        }
    }
}

pub fn run_push_all(args: &PushAllArgs, settings: CliSettings) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let ws = match load_workspace(&args.path) {
        Ok(w) => w,
        Err(e) => {
            ui::err(&e.to_string());
            return EXIT_ERR;
        }
    };
    print_workspace_warnings(&ws.project.warnings, &ws.warnings);

    let mut targets: Vec<WorkspaceRepo> = ws
        .repos
        .into_iter()
        .filter(WorkspaceRepo::is_initialized)
        .collect();
    if targets.is_empty() {
        ui::info("没有可推送的已初始化仓库");
        return EXIT_OK;
    }
    // 稳定按深度倒序:先子模块后父仓,满足 --recurse-submodules=check。
    targets.sort_by_key(|a| std::cmp::Reverse(a.depth));

    let opts = build_update_options(args.strategy, args.ignore_whitespace, false, settings);
    let non_ff_mode = resolve_non_ff_mode(args.non_ff_mode, args.yes, settings.silent_update);

    let mut has_error = false;
    let mut rejected: Vec<WorkspaceRepo> = Vec::new();

    for target in &targets {
        let repo = match Repo::open(&target.path) {
            Ok(r) => r,
            Err(e) => {
                ui::err(&format!("{}：打开失败：{e}", target.label));
                has_error = true;
                continue;
            }
        };
        match repo.push() {
            Ok(PushOutcome::Success) => {
                if target.ahead > 0 {
                    ui::ok(&format!(
                        "{}：推送成功（{} 个提交）",
                        target.label, target.ahead
                    ));
                } else {
                    ui::ok(&format!("{}：推送成功", target.label));
                }
            }
            Ok(PushOutcome::NoUpstream) => {
                ui::warn(&format!("{}：跳过（无 upstream）", target.label));
            }
            Ok(PushOutcome::NonFastForward) => {
                if non_ff_mode != NonFfMode::Auto {
                    ui::warn(&format!("{}：远端领先，待更新后推送", target.label));
                }
                rejected.push(target.clone());
            }
            Err(e) => {
                ui::err(&format!("{}：推送失败：{e}", target.label));
                has_error = true;
            }
        }
    }

    if !rejected.is_empty() {
        match non_ff_mode {
            NonFfMode::Never => {
                let names: Vec<&str> = rejected.iter().map(|r| r.label.as_str()).collect();
                ui::err(&format!(
                    "以下仓库远端领先，未自动更新：{}",
                    names.join("、")
                ));
                return EXIT_ERR;
            }
            NonFfMode::Ask => {
                let names: Vec<&str> = rejected.iter().map(|r| r.label.as_str()).collect();
                if !std::io::stdin().is_terminal() {
                    ui::err(&format!(
                        "以下仓库远端领先（非交互终端未自动更新）：{}",
                        names.join("、")
                    ));
                    return EXIT_ERR;
                }
                let prompt = format!(
                    "以下仓库远端领先：{}\n按当前策略「{}」逐个更新后推送？",
                    names.join("、"),
                    strategy_label(opts.strategy)
                );
                match ui::confirm(&prompt, true) {
                    Ok(true) => {}
                    Ok(false) => {
                        ui::info("已跳过更新后推送");
                        return EXIT_ERR;
                    }
                    Err(e) => {
                        ui::err(&format!("读取确认输入失败：{e}"));
                        return EXIT_ERR;
                    }
                }
            }
            NonFfMode::Auto => {}
        }

        for target in &rejected {
            let repo = match Repo::open(&target.path) {
                Ok(r) => r,
                Err(e) => {
                    ui::err(&format!("{}：打开失败：{e}", target.label));
                    has_error = true;
                    continue;
                }
            };
            match check_existing_conflict(&repo) {
                Ok(Some(state)) => {
                    print_existing_conflict(repo.workdir(), &state, false);
                    return EXIT_CONFLICT;
                }
                Err(e) => {
                    ui::err(&format!("{}：检查冲突状态失败：{e}", target.label));
                    has_error = true;
                    continue;
                }
                Ok(None) => {}
            }

            let outcome = match execute_repo_update(&repo, &opts) {
                Ok(o) => o,
                Err(e) => {
                    ui::err(&format!("{}：更新失败：{e}", target.label));
                    has_error = true;
                    continue;
                }
            };

            match outcome {
                UpdateOutcome::Conflicted { files, autostash } => {
                    ui::print_conflict(repo.workdir(), &files, autostash.as_ref(), false);
                    return EXIT_CONFLICT;
                }
                UpdateOutcome::StashRestoreConflict { files } => {
                    ui::print_stash_conflict(repo.workdir(), &files, false);
                    return EXIT_CONFLICT;
                }
                UpdateOutcome::SubmoduleSyncFailed { error } => {
                    ui::err(&format!(
                        "{}：更新完成但子仓库同步失败：{error}",
                        target.label
                    ));
                    has_error = true;
                    continue;
                }
                _ => {}
            }

            match repo.push() {
                Ok(PushOutcome::Success) => {
                    ui::ok(&format!("{}：更新后推送成功", target.label));
                }
                Ok(PushOutcome::NoUpstream) => {
                    ui::warn(&format!("{}：更新成功，但无 upstream 未推送", target.label));
                }
                Ok(PushOutcome::NonFastForward) => {
                    ui::err(&format!("{}：更新成功，但推送时远端再次领先", target.label));
                    has_error = true;
                }
                Err(e) => {
                    ui::err(&format!("{}：更新成功，但推送失败：{e}", target.label));
                    has_error = true;
                }
            }
        }
    }

    if has_error {
        EXIT_ERR
    } else {
        EXIT_OK
    }
}

pub fn run_continue(args: &PathArg) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let repo = match open_single_repo(&args.path, "update-all") {
        Ok(r) => r,
        Err(e) => {
            ui::err(&e);
            return EXIT_ERR;
        }
    };
    let state = match repo.conflict_state() {
        Ok(s) => s,
        Err(e) => {
            ui::err(&format!("读取冲突状态失败：{e}"));
            return EXIT_ERR;
        }
    };

    if state.kind != IntegrationKind::None {
        return match repo.continue_update(state.autostash, false) {
            Ok(outcome) => handle_update_outcome(None, repo.workdir(), outcome, false),
            Err(e) => {
                ui::err(&format!("继续整合失败：{e}"));
                EXIT_ERR
            }
        };
    }

    if !state.files.is_empty() {
        let files: Vec<PathBuf> = state.files.iter().map(|f| f.path.clone()).collect();
        ui::print_stash_conflict(repo.workdir(), &files, false);
        return EXIT_CONFLICT;
    }

    if state.autostash.is_some() {
        return match repo.finish_stash_restore(state.autostash) {
            Ok(()) => {
                if let Some(warning) = state.restore_warning {
                    ui::warn(&format!(
                        "部分改动还原失败，已保留 autostash 备份。\n{warning}"
                    ));
                } else {
                    ui::ok("已完成 autostash 还原并清理暂存，改动已保留在工作区");
                }
                EXIT_OK
            }
            Err(e) => {
                ui::err(&format!("清理 autostash 失败：{e}"));
                EXIT_ERR
            }
        };
    }

    ui::info("没有待继续的整合或冲突。");
    EXIT_OK
}

pub fn run_abort(args: &PathArg) -> i32 {
    if let Err(e) = Repo::check_git() {
        ui::err(&e.to_string());
        return EXIT_ERR;
    }
    let repo = match open_single_repo(&args.path, "update-all") {
        Ok(r) => r,
        Err(e) => {
            ui::err(&e);
            return EXIT_ERR;
        }
    };
    let state = match repo.conflict_state() {
        Ok(s) => s,
        Err(e) => {
            ui::err(&format!("读取冲突状态失败：{e}"));
            return EXIT_ERR;
        }
    };

    if state.kind != IntegrationKind::None {
        let has_stash = state.autostash.is_some();
        return match repo.abort_update(state.autostash) {
            Ok(()) => {
                if has_stash {
                    ui::ok("已放弃整合，并还原更新前的 autostash 改动");
                } else {
                    ui::ok("已放弃整合");
                }
                EXIT_OK
            }
            Err(e) => {
                ui::err(&format!("放弃整合失败：{e}"));
                EXIT_ERR
            }
        };
    }

    if !state.files.is_empty() {
        return match repo.abort_stash_restore() {
            Ok(()) => {
                if let Some(stash) = state.autostash {
                    ui::ok(&format!(
                        "已重置工作区并保留 autostash（{}），可随时手动 `git stash pop` 取回",
                        stash.label
                    ));
                } else {
                    ui::ok("已重置工作区并保留 autostash");
                }
                EXIT_OK
            }
            Err(e) => {
                ui::err(&format!("放弃 stash 还原失败：{e}"));
                EXIT_ERR
            }
        };
    }

    if let Some(stash) = state.autostash {
        ui::info(&format!(
            "没有进行中的整合或活跃冲突（检测到残留 autostash：{}，可运行 `gs continue` 清理或手动 `git stash list` 查看）。",
            stash.label
        ));
    } else {
        ui::info("没有进行中的整合或活跃冲突。");
    }
    EXIT_OK
}

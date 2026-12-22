use crate::{CancelToken, Error, LogEntry, Progress, Repo};

/// push 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum PushOutcome {
    /// 推送成功。
    Success,
    /// 当前分支没有 upstream,需要用户手动设置。
    NoUpstream,
    /// 非快进推送被拒绝(远端领先),需要先 pull。
    NonFastForward,
}

/// Push 对话框的预览:目标 upstream + 本地领先 upstream 的待推送提交,
/// 以及远端领先本地、强推会被覆盖的提交。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PushPreview {
    /// upstream 引用名(如 origin/main);None = 当前分支无 upstream。
    pub upstream: Option<String>,
    /// 本地领先 upstream 的提交(`@{u}..HEAD`,newest first)。
    pub commits: Vec<LogEntry>,
    /// 远端领先本地的提交(`HEAD..@{u}`);非空时分支已分叉,强制推送会覆盖这些。
    pub remote_ahead: Vec<LogEntry>,
}

/// 推送预览:取当前分支 upstream 及 `@{u}..HEAD` 待推送提交,供 Push 对话框做安全网。
/// 无 upstream 时返回 `upstream: None` + 空列表(由前端提示需先设上游)。
pub(crate) fn push_preview(repo: &Repo) -> Result<PushPreview, Error> {
    let upstream = repo.git_checked(&["rev-parse", "--abbrev-ref", "@{u}"])?;
    if !upstream.success {
        return Ok(PushPreview {
            upstream: None,
            commits: vec![],
            remote_ahead: vec![],
        });
    }
    let up = upstream.stdout.trim().to_string();
    let commits = crate::log::rev_range(repo, "@{u}..HEAD")?;
    let remote_ahead = crate::log::rev_range(repo, "HEAD..@{u}")?;
    Ok(PushPreview {
        upstream: Some(up),
        commits,
        remote_ahead,
    })
}

/// 推送当前分支到 upstream。
pub(crate) fn push(repo: &Repo) -> Result<PushOutcome, Error> {
    // 检查是否有 upstream
    let upstream = repo.git_checked(&["rev-parse", "--abbrev-ref", "@{u}"])?;
    if !upstream.success {
        return Ok(PushOutcome::NoUpstream);
    }

    // 子模块可能未推送或没有上游。父仓只发布可从远端获取的子模块提交。
    let args = ["push", "--porcelain", "--recurse-submodules=check"];
    let result = repo.git_checked_env(&args, &[("LC_ALL", "C")])?;
    push_outcome(&args, result)
}

/// 流式推送:进度经 `on_progress` 上报,`cancel` 置位则中止。判定逻辑同 [`push`]。
/// `force_with_lease` 为真时加 `--force-with-lease`(安全强制:仅当远端未被他人推进时才覆盖)。
pub(crate) fn push_streaming(
    repo: &Repo,
    force_with_lease: bool,
    on_progress: &mut dyn FnMut(Progress),
    cancel: &CancelToken,
) -> Result<PushOutcome, Error> {
    let upstream = repo.git_checked(&["rev-parse", "--abbrev-ref", "@{u}"])?;
    if !upstream.success {
        return Ok(PushOutcome::NoUpstream);
    }

    let mut args = vec![
        "push",
        "--porcelain",
        "--progress",
        "--recurse-submodules=check",
    ];
    if force_with_lease {
        args.push("--force-with-lease");
    }
    let result = repo.git_streaming(&args, on_progress, cancel)?;
    push_outcome(&args, result)
}

fn push_outcome(args: &[&str], result: crate::git::Output) -> Result<PushOutcome, Error> {
    if result.success {
        return Ok(PushOutcome::Success);
    }

    // porcelain 在 stdout 按引用报告状态。远端策略拒绝、地址或诊断中的 rejected 都不应触发自动更新。
    let failures: Vec<_> = result
        .stdout
        .lines()
        .filter(|line| line.starts_with("!\t"))
        .collect();
    if !failures.is_empty()
        && failures.iter().all(|line| {
            matches!(
                line.split('\t').nth(2),
                Some(
                    "[rejected] (fetch first)"
                        | "[rejected] (non-fast-forward)"
                        | "[rejected] (stale info)"
                )
            )
        })
    {
        return Ok(PushOutcome::NonFastForward);
    }

    Err(Error::Git {
        args: args.iter().map(|s| s.to_string()).collect(),
        code: result.code,
        stderr: format!("{}\n{}", result.stderr.trim_end(), failures.join("\n")),
    })
}

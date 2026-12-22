use crate::{Error, Repo};
use std::path::PathBuf;

/// 指向一个 autostash 条目。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StashRef {
    /// 创建时写入的标签,用于定位与崩溃恢复。
    pub label: String,
}

/// autostash 贴回(pop)结果。
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum PopResult {
    /// 干净贴回,stash 已删除。
    Clean,
    /// 贴回冲突,stash 保留,这些文件需处理。
    Conflict(Vec<PathBuf>),
}

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// gitcore 创建的 autostash 标签前缀(用于扫描识别)。
const AUTOSTASH_TAG: &str = "gitcore-autostash:";
const TRACKED_TAG: &str = "gitcore-autostash:v2-";
const PENDING: &str = "pending:";
const RESTORING: &str = "restoring\n";

/// 生成进程内唯一的 autostash 标签(pid + 纳秒时间戳 + 单调计数),避免同进程多次创建碰撞。
pub(crate) fn autostash_label() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{TRACKED_TAG}{}-{nanos}-{seq}", std::process::id())
}

/// 从 stash subject 中提取完整的 `gitcore-autostash:...` 标签。
pub(crate) fn extract_autostash_label(subject: &str) -> Option<&str> {
    let pos = subject.find(AUTOSTASH_TAG)?;
    let tail = &subject[pos..];
    let token = tail.split_whitespace().next()?;
    Some(token)
}

// refs/stash 由所有工作树共享，stash@{N} 会随新储藏移动。用对象 ID 关联本工作树的记录。
struct AutoEntry {
    label: String,
    reff: String,
    oid: String,
}

fn autostashes(repo: &Repo) -> Result<Vec<AutoEntry>, Error> {
    Ok(list_stashes(repo)?
        .into_iter()
        .filter_map(|entry| {
            let label = extract_autostash_label(&entry.message)?;
            Some(AutoEntry {
                label: label.into(),
                reff: entry.reff,
                oid: entry.oid,
            })
        })
        .collect())
}

fn locate(repo: &Repo, label: &str) -> Result<Option<AutoEntry>, Error> {
    let mut matches = autostashes(repo)?
        .into_iter()
        .filter(|entry| entry.label == label);
    let entry = matches.next();
    if matches.next().is_some() {
        return Err(Error::Precondition(format!(
            "存在多个同标签 autostash（{label}），请手动检查 git stash list 以免误删"
        )));
    }
    Ok(entry)
}

fn record_dir(repo: &Repo) -> Result<PathBuf, Error> {
    Ok(repo.git_directories()?.0.join("gitcore-autostash"))
}

impl AutoEntry {
    fn record(&self, repo: &Repo, state: &str) -> Result<(), Error> {
        let dir = record_dir(repo)?;
        std::fs::create_dir_all(&dir)?;
        let tmp = dir.join(format!("{}.tmp", self.oid));
        std::fs::write(&tmp, state)?;
        std::fs::rename(tmp, dir.join(&self.oid))?;
        Ok(())
    }

    fn read_record(&self, dir: &std::path::Path) -> Result<Option<String>, Error> {
        match std::fs::read_to_string(dir.join(&self.oid)) {
            Ok(record) => Ok(Some(record)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn forget(&self, repo: &Repo) -> Result<(), Error> {
        let dir = record_dir(repo)?;
        match std::fs::remove_file(dir.join(&self.oid)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        }
        // 目录非空时还存在另一笔储藏。
        let _ = std::fs::remove_dir(dir);
        Ok(())
    }
}

/// 工作区脏则 stash(含 untracked)并返回引用;干净返回 None。
pub(crate) fn autostash_push(repo: &Repo, label: &str) -> Result<Option<StashRef>, Error> {
    if repo.git(&["status", "--porcelain"])?.trim().is_empty() {
        return Ok(None);
    }
    repo.git(&["stash", "push", "--include-untracked", "-m", label])?;
    // 仅子模块工作树脏时 push 也能成功退出，但没有生成储藏。
    let Some(entry) = locate(repo, label)? else {
        return Ok(None);
    };
    Ok(Some(StashRef { label: entry.label }))
}

// 原生 abort 后再次合并同一分支，提交和路径都可能相同。用本次整合创建的
// 状态文件区分两次操作。变基的 orig-head 在多次 --continue 期间保持稳定。
fn pending_key(git_dir: &std::path::Path) -> Result<Option<String>, Error> {
    for marker in [
        "MERGE_HEAD",
        "rebase-merge/orig-head",
        "rebase-apply/orig-head",
    ] {
        let path = git_dir.join(marker);
        if path.try_exists()? {
            let modified = path
                .metadata()?
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            return Ok(Some(format!("{PENDING}{marker}:{}", modified.as_nanos())));
        }
    }
    Ok(None)
}

pub(crate) fn record_integration(repo: &Repo, stash: Option<&StashRef>) -> Result<(), Error> {
    let Some(stash) = stash else { return Ok(()) };
    let entry = locate(repo, &stash.label)?
        .ok_or_else(|| Error::Precondition(format!("找不到 autostash: {}", stash.label)))?;
    let key = pending_key(&repo.git_directories()?.0)?.ok_or_else(|| {
        Error::Precondition(format!(
            "整合状态已变化，改动已保留在 stash「{}」",
            stash.label
        ))
    })?;
    entry.record(repo, &key)
}

pub(crate) fn check_integration(repo: &Repo, stash: Option<&StashRef>) -> Result<(), Error> {
    if let Some(expected) = stash {
        let current = find_autostash(repo, true)?.0;
        if current.as_ref().map(|s| &s.label) != Some(&expected.label) {
            return Err(Error::Precondition(
                "自动储藏还原状态已变化，请刷新冲突列表".into(),
            ));
        }
    }
    Ok(())
}

/// 用不可变的对象 ID 贴回，完成后再按唯一标签重新定位要删除的引用。
pub(crate) fn autostash_pop(repo: &Repo, stash: &StashRef) -> Result<PopResult, Error> {
    let entry = locate(repo, &stash.label)?
        .ok_or_else(|| Error::Precondition(format!("找不到 autostash: {}", stash.label)))?;
    // 同一文件可能同时有暂存和未暂存版本。只还原工作树会在 drop 时丢掉暂存版本。
    let env = &[("LC_ALL", "C")];
    let mut applied = repo.git_checked_env(&["stash", "apply", "--index", &entry.oid], env)?;
    // Git 在应用索引补丁前失败时才允许退回三路合并。其他失败可能已部分写入。
    let index_failed = !applied.success
        && applied
            .stderr
            .contains("conflicts in index. Try without --index.");
    if index_failed {
        applied = repo.git_checked_env(
            &["-c", "stash.index=false", "stash", "apply", &entry.oid],
            env,
        )?;
    }
    if applied.success && !index_failed {
        if let Some(current) = locate(repo, &stash.label)? {
            if current.oid == entry.oid {
                repo.git(&["stash", "drop", &current.reff])?;
            }
        }
        entry.forget(repo)?;
        return Ok(PopResult::Clean);
    }
    // 例如文本冲突同时遇到未跟踪文件重名。解决索引冲突不足以恢复这些文件。
    let mut warning = Vec::new();
    if index_failed
        || !repo
            .git_checked(&[
                "diff",
                "--quiet",
                &format!("{}^1", entry.oid),
                &format!("{}^2", entry.oid),
                "--",
            ])?
            .success
    {
        warning.push("未能完整还原暂存区，原暂存版本保留在 stash 的第二个父提交中。");
    }
    let files = crate::conflict::conflicted_files(repo)?;
    if files.is_empty()
        || applied
            .stderr
            .lines()
            .any(|line| line.starts_with("error:") || line.starts_with("fatal:"))
    {
        warning.push(applied.stderr.trim());
    }
    let warning = warning.join("\n");
    if files.is_empty() {
        entry.forget(repo)?;
        return Err(Error::Precondition(format!(
            "还原失败，改动已保留在 stash「{}」。{}",
            stash.label,
            warning.trim()
        )));
    }
    entry.record(repo, &format!("{RESTORING}{warning}"))?;
    Ok(PopResult::Conflict(files))
}

/// 已完成或已放弃的记录不能再次清理。部分还原时只移除记录，保留原始备份。
pub(crate) fn finish_autostash(repo: &Repo, stash: &StashRef, keep: bool) -> Result<(), Error> {
    let Some(entry) = locate(repo, &stash.label)? else {
        return Ok(());
    };
    let Some(record) = entry.read_record(&record_dir(repo)?)? else {
        return Ok(());
    };
    if !keep && record == RESTORING {
        repo.git(&["stash", "drop", &entry.reff])?;
    }
    entry.forget(repo)
}

/// 整合中查找尚未贴回的储藏，整合结束后只展示已确认的还原冲突。
pub(crate) fn find_autostash(
    repo: &Repo,
    integrating: bool,
) -> Result<(Option<StashRef>, Option<String>), Error> {
    let (git_dir, _) = repo.git_directories()?;
    let dir = git_dir.join("gitcore-autostash");
    if !integrating && !dir.try_exists()? {
        return Ok((None, None));
    }
    let key = if integrating {
        pending_key(&git_dir)?
    } else {
        None
    };
    for entry in autostashes(repo)? {
        let record = entry.read_record(&dir)?;
        // 旧版没有工作树记录，仅在整合尚未结束时兼容旧标签。
        let legacy = !entry.label.starts_with(TRACKED_TAG);
        let warning = match record.as_deref() {
            Some(state) if Some(state) == key.as_deref() => None,
            None if key.is_some() && legacy => None,
            Some(state) if !integrating => {
                let Some(detail) = state.strip_prefix(RESTORING) else {
                    continue;
                };
                (!detail.is_empty()).then(|| detail.to_owned())
            }
            _ => continue,
        };
        return Ok((Some(StashRef { label: entry.label }), warning));
    }
    Ok((None, None))
}

// ========== 手动 stash 管理 ==========

/// 一条 stash 记录。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StashEntry {
    /// stash@{N} 引用。
    pub reff: String,
    /// 引用序号会移动，确认时用对象 ID 校验选中的储藏。
    pub oid: String,
    /// stash 消息。
    pub message: String,
    /// 来源分支。
    pub branch: String,
}

/// 列出所有 stash。
pub(crate) fn list_stashes(repo: &Repo) -> Result<Vec<StashEntry>, Error> {
    let output = repo.git(&["stash", "list", "--format=%gd%x00%H%x00%gs"])?;
    let mut stashes = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.splitn(3, '\0');
        let (Some(reff), Some(oid), Some(subject)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // git stash 默认消息格式: "WIP on <branch>: <commit>"
        // 自定义消息: "<custom>"
        let (branch, message) = parse_stash_message(subject);
        stashes.push(StashEntry {
            reff: reff.into(),
            oid: oid.into(),
            message,
            branch,
        });
    }
    Ok(stashes)
}

/// 解析 stash 消息，提取分支名和实际消息。
fn parse_stash_message(raw: &str) -> (String, String) {
    if let Some(rest) = raw.strip_prefix("WIP on ") {
        let branch = rest
            .split(':')
            .next()
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "?".into());
        (branch, raw.to_string())
    } else if let Some(rest) = raw.strip_prefix("On ") {
        // "On <branch>: <message>"
        let branch = rest
            .split(':')
            .next()
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "?".into());
        (branch, raw.to_string())
    } else {
        ("?".into(), raw.to_string())
    }
}

/// 创建新的 stash（含 untracked 文件）；可指定仅储藏部分文件。
pub(crate) fn stash_push(
    repo: &Repo,
    message: Option<&str>,
    paths: Option<&[String]>,
) -> Result<(), Error> {
    let mut args: Vec<&str> = vec![
        "--literal-pathspecs",
        "stash",
        "push",
        "--include-untracked",
    ];
    if let Some(msg) = message {
        if !msg.is_empty() {
            args.push("-m");
            args.push(msg);
        }
    }
    if let Some(paths) = paths {
        if !paths.is_empty() {
            args.push("--");
            for p in paths {
                args.push(p.as_str());
            }
        }
    }
    repo.git(&args)?;
    Ok(())
}

// 列表打开后可能有其它工作树增删储藏，操作前核对序号当前对应的对象。
fn verify_stash(repo: &Repo, reff: &str, oid: Option<&str>) -> Result<String, Error> {
    let current = repo.git_checked(&["rev-parse", "--verify", "--end-of-options", reff])?;
    let sha = current.stdout.trim();
    if !current.success || oid.is_some_and(|expected| expected != sha) {
        return Err(Error::Precondition("储藏列表已变化，请重新选择储藏".into()));
    }
    Ok(sha.to_owned())
}

/// 应用指定 stash（保留 stash）。
pub(crate) fn stash_apply(repo: &Repo, reff: &str, oid: Option<&str>) -> Result<(), Error> {
    if oid.is_some() {
        verify_stash(repo, reff, oid)?;
    }
    repo.git(&["stash", "apply", oid.unwrap_or(reff)])?;
    Ok(())
}

/// 弹出指定 stash（apply + drop，冲突时保留）。
pub(crate) fn stash_pop(repo: &Repo, reff: &str, oid: Option<&str>) -> Result<PopResult, Error> {
    let args = if let Some(expected) = oid {
        verify_stash(repo, reff, oid)?;
        ["stash", "apply", expected]
    } else {
        ["stash", "pop", reff]
    };
    let out = repo.git_checked(&args)?;
    if out.success {
        if oid.is_some() {
            // 应用可能耗时，删除前再次核对，期间列表有变化则保留备份。
            verify_stash(repo, reff, oid)
                .and_then(|_| repo.git(&["stash", "drop", reff]))
                .map_err(|e| Error::Precondition(format!("储藏已应用，清理失败。{e}")))?;
        }
        Ok(PopResult::Clean)
    } else {
        let files = crate::conflict::conflicted_files(repo)?;
        if files.is_empty() {
            return Err(Error::Git {
                args: args.iter().map(|s| s.to_string()).collect(),
                code: out.code,
                stderr: out.stderr,
            });
        }
        Ok(PopResult::Conflict(files))
    }
}

/// 丢弃指定 stash。返回撤销凭据(commit sha + 消息,供 `stash store` 塞回)。
pub(crate) fn stash_drop(
    repo: &Repo,
    reff: &str,
    oid: Option<&str>,
) -> Result<crate::undo::UndoAction, Error> {
    // %gs = reflog subject,即 stash list 展示的消息(如 "On main: xxx")。
    let message = repo
        .git(&["log", "-g", "-1", "--pretty=format:%gs", reff])?
        .trim()
        .to_string();
    let sha = verify_stash(repo, reff, oid)?;
    repo.git(&["stash", "drop", reff])?;
    Ok(crate::undo::UndoAction::RestoreStash { sha, message })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostash_label_unique_within_same_process() {
        let a = autostash_label();
        let b = autostash_label();
        let c = autostash_label();
        assert_ne!(a, b);
        assert_ne!(b, c);
        assert_ne!(a, c);
        assert_eq!(
            extract_autostash_label(&format!("On main: {a}")),
            Some(a.as_str())
        );
    }
}

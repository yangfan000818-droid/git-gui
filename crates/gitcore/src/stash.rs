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

/// 生成进程内唯一的 autostash 标签(pid + 纳秒时间戳 + 单调计数),避免同进程多次创建碰撞。
pub(crate) fn autostash_label() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{AUTOSTASH_TAG}{}-{nanos}-{seq}", std::process::id())
}

/// 从 stash subject 中提取完整的 `gitcore-autostash:...` 标签。
pub(crate) fn extract_autostash_label(subject: &str) -> Option<&str> {
    let pos = subject.find(AUTOSTASH_TAG)?;
    let tail = &subject[pos..];
    let token = tail.split_whitespace().next()?;
    Some(token)
}

/// 工作区脏则 stash(含 untracked)并返回引用;干净返回 None。
pub(crate) fn autostash_push(repo: &Repo, label: &str) -> Result<Option<StashRef>, Error> {
    if repo.git(&["status", "--porcelain"])?.trim().is_empty() {
        return Ok(None);
    }
    repo.git(&["stash", "push", "--include-untracked", "-m", label])?;
    Ok(Some(StashRef {
        label: label.to_string(),
    }))
}

/// 按 label 定位并贴回;成功后 drop,冲突则保留 stash。
///
/// 用 `apply` + `drop` 而非 `pop`:失败时 stash 不会丢,用户改动有兜底。
pub(crate) fn autostash_pop(repo: &Repo, stash: &StashRef) -> Result<PopResult, Error> {
    let reff = locate(repo, &stash.label)?
        .ok_or_else(|| Error::Precondition(format!("找不到 autostash: {}", stash.label)))?;

    let applied = repo.git_checked(&["stash", "apply", &reff])?;
    if applied.success {
        repo.git(&["stash", "drop", &reff])?;
        Ok(PopResult::Clean)
    } else {
        Ok(PopResult::Conflict(crate::conflict::conflicted_files(
            repo,
        )?))
    }
}

/// 丢弃一个 autostash(按 label 定位);找不到则忽略(可能已被清理)。
pub(crate) fn drop_autostash(repo: &Repo, stash: &StashRef) -> Result<(), Error> {
    if let Some(reff) = locate(repo, &stash.label)? {
        repo.git(&["stash", "drop", &reff])?;
    }
    Ok(())
}

/// 扫描 stash 列表,找回 gitcore 创建的 autostash(崩溃/中断后恢复用)。
pub(crate) fn find_autostash(repo: &Repo) -> Result<Option<StashRef>, Error> {
    let list = repo.git(&["stash", "list", "--format=%gs"])?;
    for line in list.lines() {
        if let Some(label) = extract_autostash_label(line) {
            return Ok(Some(StashRef {
                label: label.to_string(),
            }));
        }
    }
    Ok(None)
}

// 在 stash 列表里按完整 label 精确查找形如 stash@{N} 的引用;多命中时报错避免误删。
fn locate(repo: &Repo, label: &str) -> Result<Option<String>, Error> {
    let expected = extract_autostash_label(label).unwrap_or_else(|| label.trim());
    let list = repo.git(&["stash", "list", "--format=%gd%x00%gs"])?;
    let mut matches = Vec::new();
    for line in list.lines() {
        let Some((reff, subject)) = line.split_once('\0') else {
            continue;
        };
        if extract_autostash_label(subject) == Some(expected) {
            matches.push(reff.to_string());
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => Err(Error::Precondition(format!(
            "存在多个同标签 autostash（{expected}），请手动检查 git stash list 以免误删"
        ))),
    }
}

// ========== 手动 stash 管理 ==========

/// 一条 stash 记录。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct StashEntry {
    /// stash@{N} 引用。
    pub reff: String,
    /// stash 消息。
    pub message: String,
    /// 来源分支。
    pub branch: String,
}

/// 列出所有 stash。
pub(crate) fn list_stashes(repo: &Repo) -> Result<Vec<StashEntry>, Error> {
    let output = repo.git(&["stash", "list", "--pretty=format:%gd%x00%gs%x00%h:%s"])?;
    let mut stashes = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.len() < 2 {
            continue;
        }
        let reff = parts[0].to_string();
        // git stash 默认消息格式: "WIP on <branch>: <commit>"
        // 自定义消息: "<custom>"
        let (branch, message) = parse_stash_message(parts[1]);
        stashes.push(StashEntry {
            reff,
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
    let mut args: Vec<&str> = vec!["stash", "push", "--include-untracked"];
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

/// 应用指定 stash（保留 stash）。
pub(crate) fn stash_apply(repo: &Repo, reff: &str) -> Result<(), Error> {
    repo.git(&["stash", "apply", reff])?;
    Ok(())
}

/// 弹出指定 stash（apply + drop，冲突时保留）。
pub(crate) fn stash_pop(repo: &Repo, reff: &str) -> Result<PopResult, Error> {
    let out = repo.git_checked(&["stash", "pop", reff])?;
    if out.success {
        Ok(PopResult::Clean)
    } else {
        Ok(PopResult::Conflict(crate::conflict::conflicted_files(
            repo,
        )?))
    }
}

/// 丢弃指定 stash。返回撤销凭据(commit sha + 消息,供 `stash store` 塞回)。
pub(crate) fn stash_drop(repo: &Repo, reff: &str) -> Result<crate::undo::UndoAction, Error> {
    let sha = repo.git(&["rev-parse", reff])?.trim().to_string();
    // %gs = reflog subject,即 stash list 展示的消息(如 "On main: xxx")。
    let message = repo
        .git(&["log", "-g", "-1", "--pretty=format:%gs", reff])?
        .trim()
        .to_string();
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

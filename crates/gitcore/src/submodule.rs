use crate::{Error, Repo, RepoStatus};
use std::path::{Path, PathBuf};

/// 子仓库信息。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Submodule {
    /// 名称（如 "vendor/dep"）。
    pub name: String,
    /// 路径（相对于主仓库根目录）。
    pub path: PathBuf,
    /// 当前状态。
    pub status: SubmoduleStatus,
    /// 复用检查子模块时已读取的工作树快照,含嵌套子模块。
    pub snapshot: Option<RepoStatus>,
    pub warning: Option<String>,
}

/// 子仓库状态。
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum SubmoduleStatus {
    /// 干净，无改动。
    Clean,
    /// 有未提交改动。
    Dirty,
    /// HEAD detached。
    Detached,
    /// 未初始化（`.git` 不存在）。
    Uninitialized,
    /// 已初始化但无法读取。
    Unavailable,
}

/// 列出所有子仓库。
pub(crate) fn list_submodules(repo: &Repo) -> Result<Vec<Submodule>, Error> {
    // 检查 .gitmodules 文件是否存在
    let gitmodules_path = repo.workdir().join(".gitmodules");
    if !gitmodules_path.exists() {
        return Ok(Vec::new());
    }

    // gitlink 的路径用 NUL 分隔,保留空格和中文。冲突的多个 stage 只列一次。
    let output = repo.git(&["ls-files", "--stage", "-z"])?;
    let mut submodules = Vec::new();
    let mut previous = None;
    for record in output.split('\0').filter(|r| r.starts_with("160000 ")) {
        let Some((_, name)) = record.split_once('\t') else {
            continue;
        };
        if previous == Some(name) {
            continue;
        }
        previous = Some(name);
        let path = PathBuf::from(name);
        let (status, snapshot, warning) = match submodule_snapshot(repo, &path) {
            Ok(Some(s)) => {
                let status = if s.dirty || !s.conflicted.is_empty() {
                    SubmoduleStatus::Dirty
                } else if s.branch.is_none() {
                    SubmoduleStatus::Detached
                } else {
                    SubmoduleStatus::Clean
                };
                (status, Some(s), None)
            }
            Ok(None) => (SubmoduleStatus::Uninitialized, None, None),
            Err(e) => (SubmoduleStatus::Unavailable, None, Some(e.to_string())),
        };
        submodules.push(Submodule {
            name: name.to_owned(),
            path,
            status,
            snapshot,
            warning,
        });
    }
    Ok(submodules)
}

fn submodule_snapshot(repo: &Repo, path: &Path) -> Result<Option<RepoStatus>, Error> {
    let mut full_path = repo.workdir().to_owned();
    for component in path.components() {
        full_path.push(component);
        if full_path.is_symlink() {
            return Err(Error::Precondition("子模块路径包含符号链接".into()));
        }
    }
    // 未初始化时在空目录运行 git 会向上找到父仓库。
    if !full_path.join(".git").try_exists()? {
        return Ok(None);
    }
    Repo::open(full_path)?.status().map(Some)
}

/// 初始化并更新子仓库到父仓库记录的提交(git submodule update --init)。
pub(crate) fn update_submodule(repo: &Repo, path: &Path) -> Result<(), Error> {
    update_submodule_cancellable(repo, path, &crate::CancelToken::default())
}

/// 同 [`update_submodule`],但支持经 `cancel` 中止正在进行的 clone/fetch。
pub(crate) fn update_submodule_cancellable(
    repo: &Repo,
    path: &Path,
    cancel: &crate::CancelToken,
) -> Result<(), Error> {
    let p = path
        .to_str()
        .ok_or_else(|| Error::Parse("子仓库路径含非 UTF-8 字符".into()))?;
    let args = ["submodule", "update", "--init", "--", p];
    let mut ignore = |_p: crate::Progress| {};
    let out = crate::git::run_streaming(repo.workdir(), &args, &mut ignore, cancel)?;
    if !out.success {
        return Err(Error::Git {
            args: args.iter().map(|s| (*s).to_string()).collect(),
            code: out.code,
            stderr: out.stderr,
        });
    }
    Ok(())
}

/// 同步子仓库的 URL 配置(git submodule sync)。
pub(crate) fn sync_submodule(repo: &Repo, path: &Path) -> Result<(), Error> {
    let p = path
        .to_str()
        .ok_or_else(|| Error::Parse("子仓库路径含非 UTF-8 字符".into()))?;
    repo.git(&["submodule", "sync", "--", p])?;
    Ok(())
}

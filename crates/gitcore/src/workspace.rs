use crate::{git, Error, Repo, RepoConfig, RepoStatus, SubmoduleStatus};
use std::fs;
use std::path::{Path, PathBuf};

/// 单仓直接打开工作树根目录。多仓保留选择的目录,每个 root 用相对路径命名。
#[derive(Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Project {
    pub path: PathBuf,
    pub roots: Vec<RepoConfig>,
    pub warnings: Vec<String>,
}

/// 展开后的工作区仓库节点(根仓或子模块,父仓严格排在子模块前)。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WorkspaceRepo {
    pub path: PathBuf,
    pub label: String,
    pub is_main: bool,
    pub parent_path: Option<PathBuf>,
    pub sub_rel_path: Option<PathBuf>,
    pub sub_status: Option<SubmoduleStatus>,
    pub depth: usize,
    pub branch: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

impl WorkspaceRepo {
    /// 是否已初始化且可读取(排除未初始化与不可用子模块)。
    pub fn is_initialized(&self) -> bool {
        !matches!(
            self.sub_status,
            Some(SubmoduleStatus::Uninitialized) | Some(SubmoduleStatus::Unavailable)
        )
    }

    /// 是否可纳入更新流程(未初始化子模块可 init,仅排除不可用子模块)。
    pub fn is_available(&self) -> bool {
        self.sub_status != Some(SubmoduleStatus::Unavailable)
    }
}

/// 工作区完整展开快照:项目发现结果 + 扁平化仓库树 + 告警列表。
#[derive(Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct WorkspaceSnapshot {
    pub project: Project,
    pub repos: Vec<WorkspaceRepo>,
    pub warnings: Vec<String>,
}

impl WorkspaceSnapshot {
    /// 是否为包含多个独立根仓库的工作区。
    pub fn is_workspace(&self) -> bool {
        !self.project.roots.is_empty()
    }
}

const MAX_DEPTH: usize = 4;
const MAX_DIRS: usize = 4096;

/// 发现项目并按 DFS 顺序展开所有根仓及其子模块(父仓严格排在子模块前)。
pub fn load_workspace(path: &Path) -> Result<WorkspaceSnapshot, Error> {
    let project = discover_project(path)?;
    let single = project.roots.is_empty();
    let roots = if single {
        vec![RepoConfig {
            name: repo_label(&project.path),
            path: project.path.clone(),
        }]
    } else {
        project.roots.clone()
    };

    let mut repos = Vec::new();
    let mut warnings = Vec::new();
    for root in roots {
        match Repo::open(&root.path).and_then(|r| r.status()) {
            Ok(snapshot) => {
                expand_repo(
                    &mut repos,
                    &mut warnings,
                    root.path,
                    root.name,
                    single,
                    None,
                    None,
                    None,
                    0,
                    Some(&snapshot),
                );
            }
            Err(e) => warnings.push(format!("{}：{e}", root.name)),
        }
    }

    if single && repos.is_empty() {
        return Err(Error::Precondition(warnings.join("\n")));
    }

    Ok(WorkspaceSnapshot {
        project,
        repos,
        warnings,
    })
}

#[allow(clippy::too_many_arguments)]
fn expand_repo(
    repos: &mut Vec<WorkspaceRepo>,
    warnings: &mut Vec<String>,
    path: PathBuf,
    label: String,
    is_main: bool,
    parent_path: Option<PathBuf>,
    sub_rel_path: Option<PathBuf>,
    sub_status: Option<SubmoduleStatus>,
    depth: usize,
    snapshot: Option<&RepoStatus>,
) {
    let (branch, ahead, behind) = match snapshot {
        Some(s) => (s.branch.clone(), s.ahead, s.behind),
        None => (None, 0, 0),
    };
    repos.push(WorkspaceRepo {
        path: path.clone(),
        label: label.clone(),
        is_main,
        parent_path,
        sub_rel_path,
        sub_status,
        depth,
        branch,
        ahead,
        behind,
    });
    if let Some(s) = snapshot {
        for child in &s.submodules {
            let child_rel = child.path.to_string_lossy();
            let child_label = if is_main {
                child_rel.into_owned()
            } else {
                format!("{label}/{child_rel}")
            };
            if let Some(ref w) = child.warning {
                warnings.push(format!("{child_label}：{w}"));
            }
            expand_repo(
                repos,
                warnings,
                path.join(&child.path),
                child_label,
                false,
                Some(path.clone()),
                Some(child.path.clone()),
                Some(child.status.clone()),
                depth + 1,
                child.snapshot.as_ref(),
            );
        }
    }
}

fn repo_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn discover_project(path: &Path) -> Result<Project, Error> {
    if !path.is_dir() {
        return Err(Error::Precondition(format!(
            "目录不存在或无法访问：{}",
            path.display()
        )));
    }
    let path = std::path::absolute(path)?;
    // 只有普通目录才向下查找。权限、仓库损坏等错误保留 Git 给出的诊断。
    match worktree(&path) {
        Ok(root) => {
            return Ok(Project {
                path: root,
                ..Default::default()
            })
        }
        Err(Error::Git { ref stderr, .. })
            if stderr.contains("not a git repository") && !path.join(".git").exists() => {}
        Err(e) => return Err(e),
    }

    let mut project = Project {
        path: path.clone(),
        ..Default::default()
    };
    let mut pending = vec![(path, 0)];
    let mut count = 0;
    while let Some((dir, depth)) = pending.pop() {
        // .git 可以是目录,也可以是 linked worktree 的指针文件。遇到仓库即停止下探。
        if dir.join(".git").exists() {
            match worktree(&dir) {
                Ok(_) => project.roots.push(RepoConfig {
                    name: dir
                        .strip_prefix(&project.path)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    path: dir,
                }),
                Err(e) => project.warnings.push(format!("{}：{e}", dir.display())),
            }
            continue;
        }
        if depth == MAX_DEPTH {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                project.warnings.push(format!("{}：{e}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let entry = entry?;
            // file_type 不跟随符号链接,避免重复收录或越出所选目录。
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules" | "target" | "dist" | "build" | "__pycache__"
                )
            {
                continue;
            }
            count += 1;
            if count > MAX_DIRS {
                return Err(Error::Precondition(
                    "子目录过多，请选择更具体的项目目录".into(),
                ));
            }
            pending.push((entry.path(), depth + 1));
        }
    }
    project.roots.sort_by(|a, b| a.name.cmp(&b.name));
    match project.roots.len() {
        0 => {
            return Err(Error::Precondition(
                project.warnings.into_iter().next().unwrap_or_else(|| {
                    format!("所选目录及其下 {MAX_DEPTH} 层子目录中未找到 Git 仓库")
                }),
            ))
        }
        1 => project.path = project.roots.remove(0).path,
        _ => {}
    }
    Ok(project)
}

fn worktree(dir: &Path) -> Result<PathBuf, Error> {
    let top = git::run_env(dir, &["rev-parse", "--show-toplevel"], &[("LC_ALL", "C")])?;
    Ok(PathBuf::from(top.trim_end_matches(['\r', '\n'])))
}

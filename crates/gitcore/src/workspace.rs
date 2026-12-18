use crate::{git, Error, RepoConfig};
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

const MAX_DEPTH: usize = 4;
const MAX_DIRS: usize = 4096;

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

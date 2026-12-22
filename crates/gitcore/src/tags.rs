use crate::{Error, Repo};

/// 一个 tag。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TagInfo {
    pub name: String,
    /// 标签引用本身的完整对象 ID，供删除时核对。注释标签的对象和目标提交不同。
    pub oid: String,
    /// 指向的提交短 sha(注释标签解引用到提交)。
    pub target: String,
    /// 注释标签的消息主题;轻量标签为所指提交的主题。
    pub message: String,
}

/// 列出所有 tag(按创建时间倒序)。
pub(crate) fn list_tags(repo: &Repo) -> Result<Vec<TagInfo>, Error> {
    let output = repo.git(&[
        "for-each-ref",
        "--sort=-creatordate",
        "--format=%(refname:strip=2)%00%(objectname:short)%00%(*objectname:short)%00%(contents:subject)%00%(objectname)",
        "refs/tags",
    ])?;
    let mut tags = Vec::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.len() < 5 {
            continue;
        }
        // 注释标签:objectname 是 tag 对象,*objectname 才是提交;轻量标签只有 objectname。
        let target = if parts[2].is_empty() {
            parts[1].to_string()
        } else {
            parts[2].to_string()
        };
        tags.push(TagInfo {
            name: parts[0].to_string(),
            oid: parts[4].to_string(),
            target,
            message: parts[3].to_string(),
        });
    }
    Ok(tags)
}

/// 创建 tag。`target` 为 None 时打在 HEAD;`message` 为 Some 时创建注释标签,否则轻量标签。
pub(crate) fn create_tag(
    repo: &Repo,
    name: &str,
    target: Option<&str>,
    message: Option<&str>,
) -> Result<(), Error> {
    let mut args = vec!["tag"];
    if let Some(m) = message {
        args.push("-a");
        args.push("-m");
        args.push(m);
    }
    args.push("--");
    args.push(name);
    if let Some(t) = target {
        args.push(t);
    }
    repo.git(&args)?;
    Ok(())
}

/// 删除 tag。
pub(crate) fn delete_tag(repo: &Repo, name: &str) -> Result<(), Error> {
    repo.git(&["tag", "-d", "--", name])?;
    Ok(())
}

/// Git 在同一次引用事务中校验旧值并删除，确认期间被替换的同名标签会得到保留。
pub(crate) fn delete_tag_checked(repo: &Repo, name: &str, oid: &str) -> Result<(), Error> {
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Precondition(
            "标签对象 ID 无效，请刷新标签列表".into(),
        ));
    }
    let reference = format!("refs/tags/{name}");
    repo.git(&["update-ref", "--no-deref", "-d", &reference, oid])?;
    Ok(())
}

/// 把一个 tag 推送到默认远程(对标 WebStorm Push Tags,补完 tag 创建→删除→推送闭环)。
pub(crate) fn push_tag(repo: &Repo, name: &str) -> Result<(), Error> {
    let remote = default_remote(repo)?;
    let refspec = format!("refs/tags/{name}");
    let out = repo.git_checked(&["push", &remote, &refspec])?;
    if out.success {
        Ok(())
    } else {
        Err(Error::Git {
            args: vec!["push".into(), remote, refspec],
            code: out.code,
            stderr: out.stderr,
        })
    }
}

/// 把所有本地 tag 推送到默认远程(对标 WebStorm Push Tags 一键全推,补齐逐条推送缺口)。
pub(crate) fn push_all_tags(repo: &Repo) -> Result<(), Error> {
    let remote = default_remote(repo)?;
    let out = repo.git_checked(&["push", &remote, "--tags"])?;
    if out.success {
        Ok(())
    } else {
        Err(Error::Git {
            args: vec!["push".into(), remote, "--tags".into()],
            code: out.code,
            stderr: out.stderr,
        })
    }
}

// 默认远程:优先当前分支 upstream 的远程名,否则取第一个 remote,都没有则报错。
fn default_remote(repo: &Repo) -> Result<String, Error> {
    let up = repo.git_checked(&["rev-parse", "--abbrev-ref", "@{u}"])?;
    if up.success {
        if let Some(remote) = up.stdout.trim().split('/').next() {
            if !remote.is_empty() {
                return Ok(remote.to_string());
            }
        }
    }
    repo.git(&["remote"])?
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(String::from)
        .ok_or_else(|| Error::Precondition("没有配置远程仓库".into()))
}

use gitcore::IntegrationStrategy;
use std::path::PathBuf;

/// 远端领先(NonFastForward)时的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NonFfMode {
    /// 自动按策略更新后推送(对应 GUI 静默模式)。
    Auto,
    /// 交互确认后更新并推送(对应 GUI 非静默模式)。
    Ask,
    /// 不自动更新,直接报错退出。
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateArgs {
    pub path: PathBuf,
    pub strategy: Option<IntegrationStrategy>,
    pub ignore_whitespace: Option<bool>,
    pub recurse_submodules: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAllArgs {
    pub path: PathBuf,
    pub strategy: Option<IntegrationStrategy>,
    pub ignore_whitespace: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushArgs {
    pub path: PathBuf,
    pub force_with_lease: bool,
    pub yes: bool,
    pub dry_run: bool,
    pub non_ff_mode: Option<NonFfMode>,
    pub strategy: Option<IntegrationStrategy>,
    pub ignore_whitespace: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushAllArgs {
    pub path: PathBuf,
    pub yes: bool,
    pub non_ff_mode: Option<NonFfMode>,
    pub strategy: Option<IntegrationStrategy>,
    pub ignore_whitespace: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathArg {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Update(UpdateArgs),
    UpdateAll(UpdateAllArgs),
    Push(PushArgs),
    PushAll(PushAllArgs),
    Continue(PathArg),
    Abort(PathArg),
    Help(Option<String>),
    Version,
}

pub fn parse_args<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let items: Vec<String> = args.into_iter().map(Into::into).collect();
    if items.is_empty() {
        return Ok(Command::Help(None));
    }

    let first = items[0].as_str();
    match first {
        "-h" | "--help" | "help" => {
            if let Some(sub) = items.get(1) {
                if let Some(canon) = canonical_subcommand(sub) {
                    return Ok(Command::Help(Some(canon.to_string())));
                }
                return Err(format!("未知子命令：{sub}\n运行 `gs --help` 查看用法。"));
            }
            return Ok(Command::Help(None));
        }
        "-V" | "--version" | "version" => return Ok(Command::Version),
        _ => {}
    }

    let Some(sub) = canonical_subcommand(first) else {
        return Err(format!("未知子命令：{first}\n运行 `gs --help` 查看用法。"));
    };
    let rest = &items[1..];

    if wants_help(rest) {
        return Ok(Command::Help(Some(sub.to_string())));
    }

    match sub {
        "update" => parse_update(rest),
        "update-all" => parse_update_all(rest),
        "push" => parse_push(rest),
        "push-all" => parse_push_all(rest),
        "continue" => parse_path_only(rest).map(Command::Continue),
        "abort" => parse_path_only(rest).map(Command::Abort),
        _ => unreachable!(),
    }
}

fn canonical_subcommand(name: &str) -> Option<&'static str> {
    match name {
        "update" | "u" => Some("update"),
        "update-all" | "ua" => Some("update-all"),
        "push" | "p" => Some("push"),
        "push-all" | "pa" => Some("push-all"),
        "continue" | "c" => Some("continue"),
        "abort" | "a" => Some("abort"),
        _ => None,
    }
}

fn wants_help(args: &[String]) -> bool {
    for a in args {
        if a == "--" {
            return false;
        }
        if a == "-h" || a == "--help" {
            return true;
        }
    }
    false
}

fn set_strategy(
    slot: &mut Option<IntegrationStrategy>,
    val: IntegrationStrategy,
) -> Result<(), String> {
    if let Some(prev) = *slot {
        if prev != val {
            return Err("不能同时指定 --merge 和 --rebase".into());
        }
    }
    *slot = Some(val);
    Ok(())
}

fn set_ignore_ws(slot: &mut Option<bool>, val: bool) -> Result<(), String> {
    if let Some(prev) = *slot {
        if prev != val {
            return Err("不能同时指定 --ignore-whitespace 和 --no-ignore-whitespace".into());
        }
    }
    *slot = Some(val);
    Ok(())
}

fn set_non_ff(slot: &mut Option<NonFfMode>, val: NonFfMode) -> Result<(), String> {
    if let Some(prev) = *slot {
        if prev != val {
            return Err(
                "不能同时指定冲突的远端领先处理选项（--auto-update / --no-auto-update / --no-update / --ask）"
                    .into(),
            );
        }
    }
    *slot = Some(val);
    Ok(())
}

fn set_path(slot: &mut Option<PathBuf>, arg: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("只能指定一个仓库路径，收到多余参数：{arg}"));
    }
    *slot = Some(PathBuf::from(arg));
    Ok(())
}

fn parse_update(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut strategy = None;
    let mut ignore_whitespace = None;
    let mut recurse_submodules = false;
    let mut positional_only = false;

    for arg in args {
        if !positional_only {
            match arg.as_str() {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "--merge" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Merge)?;
                    continue;
                }
                "--rebase" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Rebase)?;
                    continue;
                }
                "--ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, true)?;
                    continue;
                }
                "--no-ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, false)?;
                    continue;
                }
                "--recurse-submodules" => {
                    recurse_submodules = true;
                    continue;
                }
                s if s.starts_with('-') && s != "-" => {
                    return Err(format!("update 未知选项：{s}"));
                }
                _ => {}
            }
        }
        set_path(&mut path, arg)?;
    }

    Ok(Command::Update(UpdateArgs {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        strategy,
        ignore_whitespace,
        recurse_submodules,
    }))
}

fn parse_update_all(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut strategy = None;
    let mut ignore_whitespace = None;
    let mut positional_only = false;

    for arg in args {
        if !positional_only {
            match arg.as_str() {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "--merge" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Merge)?;
                    continue;
                }
                "--rebase" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Rebase)?;
                    continue;
                }
                "--ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, true)?;
                    continue;
                }
                "--no-ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, false)?;
                    continue;
                }
                s if s.starts_with('-') && s != "-" => {
                    return Err(format!("update-all 未知选项：{s}"));
                }
                _ => {}
            }
        }
        set_path(&mut path, arg)?;
    }

    Ok(Command::UpdateAll(UpdateAllArgs {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        strategy,
        ignore_whitespace,
    }))
}

fn parse_push(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut force_with_lease = false;
    let mut yes = false;
    let mut dry_run = false;
    let mut non_ff_mode = None;
    let mut strategy = None;
    let mut ignore_whitespace = None;
    let mut positional_only = false;

    for arg in args {
        if !positional_only {
            match arg.as_str() {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "-f" | "--force-with-lease" => {
                    force_with_lease = true;
                    continue;
                }
                "-y" | "--yes" => {
                    yes = true;
                    continue;
                }
                "--dry-run" | "--preview" => {
                    dry_run = true;
                    continue;
                }
                "--auto-update" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Auto)?;
                    continue;
                }
                "--no-auto-update" | "--no-update" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Never)?;
                    continue;
                }
                "--ask" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Ask)?;
                    continue;
                }
                "--merge" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Merge)?;
                    continue;
                }
                "--rebase" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Rebase)?;
                    continue;
                }
                "--ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, true)?;
                    continue;
                }
                "--no-ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, false)?;
                    continue;
                }
                s if s.starts_with('-') && s != "-" => {
                    return Err(format!("push 未知选项：{s}"));
                }
                _ => {}
            }
        }
        set_path(&mut path, arg)?;
    }

    Ok(Command::Push(PushArgs {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        force_with_lease,
        yes,
        dry_run,
        non_ff_mode,
        strategy,
        ignore_whitespace,
    }))
}

fn parse_push_all(args: &[String]) -> Result<Command, String> {
    let mut path = None;
    let mut yes = false;
    let mut non_ff_mode = None;
    let mut strategy = None;
    let mut ignore_whitespace = None;
    let mut positional_only = false;

    for arg in args {
        if !positional_only {
            match arg.as_str() {
                "--" => {
                    positional_only = true;
                    continue;
                }
                "-y" | "--yes" => {
                    yes = true;
                    continue;
                }
                "--auto-update" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Auto)?;
                    continue;
                }
                "--no-auto-update" | "--no-update" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Never)?;
                    continue;
                }
                "--ask" => {
                    set_non_ff(&mut non_ff_mode, NonFfMode::Ask)?;
                    continue;
                }
                "--merge" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Merge)?;
                    continue;
                }
                "--rebase" => {
                    set_strategy(&mut strategy, IntegrationStrategy::Rebase)?;
                    continue;
                }
                "--ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, true)?;
                    continue;
                }
                "--no-ignore-whitespace" => {
                    set_ignore_ws(&mut ignore_whitespace, false)?;
                    continue;
                }
                s if s.starts_with('-') && s != "-" => {
                    return Err(format!("push-all 未知选项：{s}"));
                }
                _ => {}
            }
        }
        set_path(&mut path, arg)?;
    }

    Ok(Command::PushAll(PushAllArgs {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        yes,
        non_ff_mode,
        strategy,
        ignore_whitespace,
    }))
}

fn parse_path_only(args: &[String]) -> Result<PathArg, String> {
    let mut path = None;
    let mut positional_only = false;

    for arg in args {
        if !positional_only {
            match arg.as_str() {
                "--" => {
                    positional_only = true;
                    continue;
                }
                s if s.starts_with('-') && s != "-" => {
                    return Err(format!("未知选项：{s}"));
                }
                _ => {}
            }
        }
        set_path(&mut path, arg)?;
    }

    Ok(PathArg {
        path: path.unwrap_or_else(|| PathBuf::from(".")),
    })
}

pub fn version_text() -> String {
    format!("gs {} (GitSail CLI)", env!("CARGO_PKG_VERSION"))
}

pub fn help_text(subcommand: Option<&str>) -> &'static str {
    match subcommand {
        Some("update") => {
            "用法：gs update [选项] [路径]    （别名：gs u）

安全更新单个仓库：autostash → fetch → 快进/合并/变基 → 自动还原。

选项：
  --merge                  使用合并策略（覆盖全局设置）
  --rebase                 使用变基策略（覆盖全局设置）
  --ignore-whitespace      整合时忽略空白差异（默认沿用全局设置）
  --no-ignore-whitespace   整合时不忽略空白差异
  --recurse-submodules     同步递归更新子模块到父仓记录提交
  -h, --help               显示此帮助"
        }
        Some("update-all") => {
            "用法：gs update-all [选项] [路径]    （别名：gs ua）

批量更新当前项目或工作区的所有仓库：
- 单仓项目：先更新主仓，再逐个在各自当前分支更新子模块（不 detach，未初始化先 init）
- 多仓工作区：按父→子顺序逐个在各自当前分支更新

选项：
  --merge                  使用合并策略（覆盖全局设置）
  --rebase                 使用变基策略（覆盖全局设置）
  --ignore-whitespace      整合时忽略空白差异（默认沿用全局设置）
  --no-ignore-whitespace   整合时不忽略空白差异
  -h, --help               显示此帮助"
        }
        Some("push") => {
            "用法：gs push [选项] [路径]    （别名：gs p）

推送单个仓库当前分支到 upstream；远端领先时默认按全局设置自动更新后推送。

选项：
  -f, --force-with-lease   安全强制推送（仅在远端未被他人推进时覆盖）
  -y, --yes                跳过交互确认（用于自动更新或强制推送）
  --dry-run, --preview     只预览目标 upstream 与待推提交，不实际推送
  --auto-update            远端领先时自动按策略更新后推送
  --no-auto-update         远端领先时不自动更新，直接失败（同 --no-update）
  --ask                    远端领先时交互确认后再更新并推送
  --merge                  更新后推送时使用合并策略
  --rebase                 更新后推送时使用变基策略
  --ignore-whitespace      整合时忽略空白差异
  --no-ignore-whitespace   整合时不忽略空白差异
  -h, --help               显示此帮助"
        }
        Some("push-all") => {
            "用法：gs push-all [选项] [路径]    （别名：gs pa）

批量推送当前项目或工作区的所有已初始化仓库（按子模块深度倒序，先子后父）。
远端领先的仓库默认按全局设置逐个更新后推送，与桌面端「全部推送」一致。

选项：
  -y, --yes                跳过交互确认
  --auto-update            远端领先时自动按策略更新后推送
  --no-auto-update         远端领先时不自动更新，直接失败（同 --no-update）
  --ask                    远端领先时交互确认后再更新并推送
  --merge                  更新后推送时使用合并策略
  --rebase                 更新后推送时使用变基策略
  --ignore-whitespace      整合时忽略空白差异
  --no-ignore-whitespace   整合时不忽略空白差异
  -h, --help               显示此帮助"
        }
        Some("continue") => {
            "用法：gs continue [路径]    （别名：gs c）

冲突解决并 git add 后，继续完成未完成的整合（并自动还原/清理 autostash）。"
        }
        Some("abort") => {
            "用法：gs abort [路径]    （别名：gs a）

放弃未完成的整合（并还原 autostash），或在活跃 stash 还原冲突时重置工作区并保留 stash。"
        }
        _ => {
            "GitSail CLI (gs) — 与桌面端 GitSail 共享同一套安全更新/推送核心

用法：gs <命令> [选项] [路径]

命令：
  update, u       安全更新单个仓库（autostash → fetch → 整合 → 还原）
  update-all, ua  批量更新项目/工作区及子模块（留在各自当前分支）
  push, p         推送单个仓库（远端领先时按设置自动更新后推送）
  push-all, pa    批量推送所有已初始化仓库（先子后父，对齐全部推送）
  continue, c     冲突解决后继续完成整合与 autostash 还原
  abort, a        放弃未完成的整合或活跃 stash 还原冲突
  help [命令]     显示帮助

全局选项：
  -h, --help      显示帮助
  -V, --version   显示版本

退出码：0 成功，1 失败，2 存在需处理的冲突。
运行 `gs <命令> --help` 查看各命令详细选项。"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &[&str]) -> Result<Command, String> {
        parse_args(s.iter().copied())
    }

    #[test]
    fn empty_and_help_and_version() {
        assert_eq!(parse(&[]), Ok(Command::Help(None)));
        assert_eq!(parse(&["-h"]), Ok(Command::Help(None)));
        assert_eq!(
            parse(&["help", "pa"]),
            Ok(Command::Help(Some("push-all".into())))
        );
        assert_eq!(
            parse(&["push", "--help"]),
            Ok(Command::Help(Some("push".into())))
        );
        assert_eq!(parse(&["-V"]), Ok(Command::Version));
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
    }

    #[test]
    fn update_and_update_all_aliases_and_flags() {
        assert_eq!(
            parse(&[
                "u",
                "/tmp/repo",
                "--rebase",
                "--no-ignore-whitespace",
                "--recurse-submodules"
            ]),
            Ok(Command::Update(UpdateArgs {
                path: PathBuf::from("/tmp/repo"),
                strategy: Some(IntegrationStrategy::Rebase),
                ignore_whitespace: Some(false),
                recurse_submodules: true,
            }))
        );
        assert_eq!(
            parse(&["ua", "--merge", "--", "-weird"]),
            Ok(Command::UpdateAll(UpdateAllArgs {
                path: PathBuf::from("-weird"),
                strategy: Some(IntegrationStrategy::Merge),
                ignore_whitespace: None,
            }))
        );
    }

    #[test]
    fn push_and_push_all_flags() {
        assert_eq!(
            parse(&["p", "-f", "-y", "--dry-run", "--no-update", "sub"]),
            Ok(Command::Push(PushArgs {
                path: PathBuf::from("sub"),
                force_with_lease: true,
                yes: true,
                dry_run: true,
                non_ff_mode: Some(NonFfMode::Never),
                strategy: None,
                ignore_whitespace: None,
            }))
        );
        assert_eq!(
            parse(&["pa", "--ask", "--rebase", "--ignore-whitespace"]),
            Ok(Command::PushAll(PushAllArgs {
                path: PathBuf::from("."),
                yes: false,
                non_ff_mode: Some(NonFfMode::Ask),
                strategy: Some(IntegrationStrategy::Rebase),
                ignore_whitespace: Some(true),
            }))
        );
    }

    #[test]
    fn continue_and_abort() {
        assert_eq!(
            parse(&["c"]),
            Ok(Command::Continue(PathArg {
                path: PathBuf::from("."),
            }))
        );
        assert_eq!(
            parse(&["a", "repo/sub"]),
            Ok(Command::Abort(PathArg {
                path: PathBuf::from("repo/sub"),
            }))
        );
    }

    #[test]
    fn conflicting_and_invalid_args_error() {
        assert!(parse(&["unknown"]).is_err());
        assert!(parse(&["help", "unknown"]).is_err());
        assert!(parse(&["update", "--merge", "--rebase"]).is_err());
        assert!(parse(&["update", "--ignore-whitespace", "--no-ignore-whitespace"]).is_err());
        assert!(parse(&["push", "--auto-update", "--no-auto-update"]).is_err());
        assert!(parse(&["push", "--bogus"]).is_err());
        assert!(parse(&["update", "a", "b"]).is_err());
    }
}

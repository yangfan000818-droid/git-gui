use gitcore::{Progress, StashRef};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

fn color_enabled(is_tty: bool) -> bool {
    is_tty && std::env::var_os("NO_COLOR").is_none()
}

fn paint(text: &str, code: &str, is_tty: bool) -> String {
    if color_enabled(is_tty) {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

pub fn ok(msg: &str) {
    let icon = paint("✓", "32", io::stdout().is_terminal());
    println!("{icon} {msg}");
}

pub fn warn(msg: &str) {
    let icon = paint("⚠", "33", io::stdout().is_terminal());
    println!("{icon} {msg}");
}

pub fn err(msg: &str) {
    let icon = paint("✕", "31", io::stderr().is_terminal());
    eprintln!("{icon} {msg}");
}

pub fn info(msg: &str) {
    println!("{msg}");
}

/// 终端交互确认;非交互 stdin 时由调用方先行处理。
pub fn confirm(prompt: &str, default_yes: bool) -> io::Result<bool> {
    let suffix = if default_yes { "[Y/n]" } else { "[y/N]" };
    let mut stderr = io::stderr();
    write!(stderr, "{prompt} {suffix} ")?;
    stderr.flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let trimmed = line.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Ok(default_yes);
    }
    Ok(matches!(trimmed.as_str(), "y" | "yes"))
}

/// TTY 进度条单行刷新器;非 TTY 静默不刷屏。
pub struct ProgressPrinter {
    active: bool,
    last_len: usize,
}

impl ProgressPrinter {
    pub fn new() -> Self {
        Self {
            active: io::stderr().is_terminal(),
            last_len: 0,
        }
    }

    pub fn update(&mut self, p: Progress) {
        if !self.active {
            return;
        }
        let text = match p.percent {
            Some(pct) => format!("… {} ({pct}%)", p.phase),
            None => format!("… {}", p.phase),
        };
        let pad = self.last_len.saturating_sub(text.len());
        let mut stderr = io::stderr();
        let _ = write!(stderr, "\r{text}{}", " ".repeat(pad));
        let _ = stderr.flush();
        self.last_len = text.len();
    }

    pub fn finish(&mut self) {
        if !self.active || self.last_len == 0 {
            return;
        }
        let mut stderr = io::stderr();
        let _ = write!(stderr, "\r{}\r", " ".repeat(self.last_len));
        let _ = stderr.flush();
        self.last_len = 0;
    }
}

impl Drop for ProgressPrinter {
    fn drop(&mut self) {
        self.finish();
    }
}

fn format_path_arg(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.contains(char::is_whitespace) {
        format!("\"{s}\"")
    } else {
        s.into_owned()
    }
}

pub fn print_conflict(
    repo_path: &Path,
    files: &[PathBuf],
    autostash: Option<&StashRef>,
    hint_rerun_all: bool,
) {
    let p_arg = format_path_arg(repo_path);
    warn(&format!("发现冲突：{p_arg}"));
    for f in files {
        println!("  - {}", f.display());
    }
    if let Some(stash) = autostash {
        info(&format!("  已保留 autostash：{}", stash.label));
    }
    info(&format!(
        "  解决冲突并执行 `git add` 后，运行：gs continue {p_arg}"
    ));
    info(&format!("  或放弃本次整合：gs abort {p_arg}"));
    if hint_rerun_all {
        info("  处理完成后可重新运行 `gs update-all` 继续更新剩余仓库。");
    }
}

pub fn print_stash_conflict(repo_path: &Path, files: &[PathBuf], hint_rerun_all: bool) {
    let p_arg = format_path_arg(repo_path);
    warn(&format!("整合成功，但还原 autostash 时发生冲突：{p_arg}"));
    for f in files {
        println!("  - {}", f.display());
    }
    info(&format!(
        "  解决冲突并执行 `git add` 后，运行：gs continue {p_arg}"
    ));
    info(&format!("  或重置工作区并保留 autostash：gs abort {p_arg}"));
    if hint_rerun_all {
        info("  处理完成后可重新运行 `gs update-all` 继续更新剩余仓库。");
    }
}

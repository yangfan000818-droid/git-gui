//! 冲突解决:把冲突文件解析成片段,魔法棒分类,按选择重建写回。
//!
//! 三版本来自 git 的 zdiff3 冲突标记(整合时强制开启),
//! 因此无需自己实现 diff3,直接解析标记即可。

use crate::{conflict::file_stages, Error, Repo};
use std::path::Path;

/// 文件的一个片段:无冲突文本,或一个冲突块。
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum Segment {
    /// 冲突块外的原文。
    Clean(String),
    /// 行级魔法棒在冲突块内自动定夺的文本(下游同 Clean 直接输出)。
    AutoResolved(String),
    Conflict(ConflictHunk),
}

/// 一个冲突块的三个版本。
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ConflictHunk {
    pub ours: String,
    pub base: String,
    pub theirs: String,
}

/// 魔法棒对一个 hunk 的判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// ours 相对 base 没变 → 自动取 theirs。
    AutoTheirs,
    /// theirs 相对 base 没变 → 自动取 ours。
    AutoOurs,
    /// 两边都改了 → 需人工。
    NeedsUser,
}

/// 重建时对一个冲突块的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
pub enum Choice {
    Ours,
    Theirs,
    Base,
}

impl ConflictHunk {
    /// 魔法棒:依据三版本判断能否自动解决(整块级)。
    pub fn magic(&self) -> Resolution {
        if self.ours == self.base {
            Resolution::AutoTheirs
        } else if self.theirs == self.base {
            Resolution::AutoOurs
        } else {
            Resolution::NeedsUser
        }
    }

    /// 行级魔法棒:在 hunk 内部跑行级 diff3,把只有一边改动的行自动定夺,
    /// 返回细分后的片段序列——整块可解 → 单个 AutoResolved;部分可解 →
    /// AutoResolved/Conflict 交替;完全不可解 → 单个 Conflict。
    pub fn refine(&self) -> Vec<Segment> {
        crate::diff3::merge3(&self.ours, &self.base, &self.theirs)
            .into_iter()
            .map(|m| match m {
                crate::diff3::Merge::Resolved(t) => Segment::AutoResolved(t),
                crate::diff3::Merge::Conflict { ours, base, theirs } => {
                    Segment::Conflict(ConflictHunk { ours, base, theirs })
                }
            })
            .collect()
    }
}

impl Resolution {
    /// 魔法棒能自动定夺时给出选择,否则 None(需人工)。
    pub fn auto_choice(self) -> Option<Choice> {
        match self {
            Resolution::AutoOurs => Some(Choice::Ours),
            Resolution::AutoTheirs => Some(Choice::Theirs),
            Resolution::NeedsUser => None,
        }
    }
}

/// 匹配行首连续 `ch` 字符并返回数量(至少 7 个),要求紧跟空白/行尾(或 `=` 仅跟行尾)。
fn marker_run_len(line: &str, ch: char, allow_label: bool) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let count = trimmed.bytes().take_while(|&b| b == ch as u8).count();
    if count < 7 {
        return None;
    }
    let rest = &trimmed[count..];
    if allow_label {
        (rest.is_empty() || rest.starts_with(' ')).then_some(count)
    } else {
        rest.is_empty().then_some(count)
    }
}

/// 解析 zdiff3 / 标准 2-way 冲突文件成片段序列;标记行本身被丢弃。
/// 对正文中偶然出现的字面量 `<<<<<<<` 行做容错:在见到 `|||||||`/`=======` 前
/// 若遇到新起点,或直到 EOF 未闭合,均把假起点原样退回 Clean,避免丢行。
pub fn parse_conflicts(text: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut clean = String::new();
    let mut iter = text.split_inclusive('\n').peekable();

    while let Some(line) = iter.next() {
        let Some(marker_len) = marker_run_len(line, '<', true) else {
            clean.push_str(line);
            continue;
        };

        // 收集 candidate 冲突块;若未闭合则整段回退到 clean。
        enum Phase {
            Ours,
            Base,
            Theirs,
        }
        let mut raw = String::from(line);
        let mut ours = String::new();
        let mut base = String::new();
        let mut theirs = String::new();
        let mut phase = Phase::Ours;
        let mut cur_len = marker_len;
        let mut closed = false;

        for l in iter.by_ref() {
            match phase {
                Phase::Ours => {
                    if let Some(next_len) = marker_run_len(l, '<', true) {
                        // 尚未见到 ||||||| 或 ======= 又遇到新的 <<<<<<<:前一个起点是正文假标记。
                        clean.push_str(&raw);
                        raw.clear();
                        raw.push_str(l);
                        ours.clear();
                        cur_len = next_len;
                    } else if marker_run_len(l, '|', true) == Some(cur_len) {
                        raw.push_str(l);
                        phase = Phase::Base;
                    } else if marker_run_len(l, '=', false) == Some(cur_len) {
                        raw.push_str(l);
                        phase = Phase::Theirs;
                    } else {
                        raw.push_str(l);
                        ours.push_str(l);
                    }
                }
                Phase::Base => {
                    if marker_run_len(l, '=', false) == Some(cur_len) {
                        raw.push_str(l);
                        phase = Phase::Theirs;
                    } else {
                        raw.push_str(l);
                        base.push_str(l);
                    }
                }
                Phase::Theirs => {
                    if marker_run_len(l, '>', true) == Some(cur_len) {
                        closed = true;
                        break;
                    }
                    raw.push_str(l);
                    theirs.push_str(l);
                }
            }
        }

        if closed {
            if !clean.is_empty() {
                segments.push(Segment::Clean(std::mem::take(&mut clean)));
            }
            segments.push(Segment::Conflict(ConflictHunk { ours, base, theirs }));
        } else {
            // 未闭合:保留原文,不丢弃任何内容。
            clean.push_str(&raw);
        }
    }
    if !clean.is_empty() {
        segments.push(Segment::Clean(clean));
    }
    segments
}

/// 对片段序列做行级精化:每个冲突块内部跑行级 diff3,把只有一边改动的子区域
/// 自动定夺,展开成 Clean/Conflict 子序列;Clean 段原样保留。
pub fn refine_segments(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out = Vec::with_capacity(segments.len());
    for seg in segments {
        match seg {
            Segment::Conflict(h) => out.extend(h.refine()),
            clean => out.push(clean),
        }
    }
    out
}

/// 按每个冲突块的选择重建文件文本;choices 与 Conflict 段一一对应,
/// 不足处默认取 ours。
pub fn rebuild(segments: &[Segment], choices: &[Choice]) -> String {
    let mut out = String::new();
    let mut ci = 0;
    for seg in segments {
        match seg {
            Segment::Clean(t) | Segment::AutoResolved(t) => out.push_str(t),
            Segment::Conflict(h) => {
                let choice = choices.get(ci).copied().unwrap_or(Choice::Ours);
                ci += 1;
                out.push_str(match choice {
                    Choice::Ours => &h.ours,
                    Choice::Theirs => &h.theirs,
                    Choice::Base => &h.base,
                });
            }
        }
    }
    out
}

/// 读取一个冲突文件并解析成片段。
pub(crate) fn read_conflict(repo: &Repo, path: &Path) -> Result<Vec<Segment>, Error> {
    let abs = repo.workdir().join(path);
    let meta = abs.symlink_metadata().map_err(|_| {
        Error::Precondition(format!(
            "冲突文件「{}」不在工作区中，无法按文本解析",
            path.display()
        ))
    })?;
    let ft = meta.file_type();
    if ft.is_dir() {
        return Err(Error::Precondition(format!(
            "「{}」是目录或子模块，无法按文本解析冲突，请整文件取舍",
            path.display()
        )));
    }
    if ft.is_symlink() {
        return Err(Error::Precondition(format!(
            "「{}」是符号链接，无法按文本解析冲突，请整文件取舍",
            path.display()
        )));
    }
    let bytes = std::fs::read(&abs)?;
    if bytes.contains(&0) {
        return Err(Error::Precondition(
            "文件含二进制内容，无法按文本解析冲突，请使用「接受您的/他们的」".into(),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        Error::Precondition(
            "文件含非 UTF-8 编码，无法按文本解析冲突，请使用「接受您的/他们的」".into(),
        )
    })?;
    Ok(refine_segments(parse_conflicts(&text)))
}

/// 写回解决结果并 git add(标记冲突已解决)。
pub(crate) fn write_resolution(repo: &Repo, path: &Path, text: &str) -> Result<(), Error> {
    repo.with_write_lock(|| {
        let abs = repo.workdir().join(path);
        if let Ok(meta) = abs.symlink_metadata() {
            if meta.is_dir() {
                return Err(Error::Precondition(format!(
                    "目标路径「{}」是目录或子模块，无法以文本方式写回",
                    path.display()
                )));
            }
        }
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&abs, text)?;
        repo.git(&["--literal-pathspecs", "add", "--", &path_str(path)?])?;
        Ok(())
    })
}

/// 选边:取本地或对方整份(二进制 / add-add / 子模块 / 符号链接 选边用)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
pub enum Side {
    Ours,
    Theirs,
}

// 与整文件选边一样，在持锁后复查索引，避免旧窗口覆盖已经解决的路径。
fn unmerged_path(repo: &Repo, path: &Path) -> Result<String, Error> {
    let p = path_str(path)?;
    if file_stages(repo, &p, "-u")?.iter().all(Option::is_none) {
        return Err(Error::Precondition(format!(
            "「{p}」已无未解决的冲突，请刷新冲突列表"
        )));
    }
    Ok(p)
}

/// 保留工作区中现有的文件版本并标记已解决
/// (modify/delete 保留本地改动、delete/modify 保留对方改动)。
pub(crate) fn resolve_keep(repo: &Repo, path: &Path) -> Result<(), Error> {
    repo.with_write_lock(|| {
        let p = unmerged_path(repo, path)?;
        let abs = repo.workdir().join(path);
        if abs.symlink_metadata().is_err() {
            return Err(Error::Precondition(format!(
                "工作区中不存在「{}」，无法保留；如需删除请改选「接受删除」",
                path.display()
            )));
        }
        repo.git(&["--literal-pathspecs", "add", "--", &p])?;
        Ok(())
    })
}

/// 接受删除:从工作区与索引移除该文件(标记冲突已解决)。
pub(crate) fn resolve_remove(repo: &Repo, path: &Path) -> Result<(), Error> {
    repo.with_write_lock(|| {
        let p = unmerged_path(repo, path)?;
        let out = repo.git_checked(&["--literal-pathspecs", "rm", "-f", "--", &p])?;
        if !out.success {
            // 双方删除(DD)或工作区/索引已无匹配条目时,回退 update-index --force-remove 清掉冲突 stage。
            repo.git(&["update-index", "--force-remove", "--", &p])?;
            let abs = repo.workdir().join(path);
            if let Ok(meta) = abs.symlink_metadata() {
                if !meta.is_dir() {
                    let _ = std::fs::remove_file(&abs);
                }
            }
        }
        Ok(())
    })
}

/// 取某一侧整份内容(checkout --ours/--theirs)并 git add(二进制 / add-add 选边)。
pub(crate) fn resolve_take_side(repo: &Repo, path: &Path, side: Side) -> Result<(), Error> {
    repo.with_write_lock(|| {
        let p = path_str(path)?;
        let [_, ours, theirs] = file_stages(repo, &p, "-u")?;
        let (flag, stage) = match side {
            Side::Ours => ("--ours", ours),
            Side::Theirs => ("--theirs", theirs),
        };
        let stage = stage.ok_or_else(|| {
            Error::Precondition(format!("「{p}」已无所选冲突版本，请刷新冲突列表"))
        })?;
        if stage.mode == "160000" {
            // git add 会记录子仓当前 HEAD,未初始化时还会失败。直接写入所选 gitlink。
            repo.git(&["update-index", "--cacheinfo", "160000", &stage.oid, &p])?;
        } else {
            repo.git(&["--literal-pathspecs", "checkout", flag, "--", &p])?;
            repo.git(&["--literal-pathspecs", "add", "--", &p])?;
        }
        Ok(())
    })
}

/// 撤销一次已解决:`checkout -m` 重放合并,把冲突标记写回工作区、三个 stage 写回索引。
///
/// 只对两侧 blob 都在的类型有效(内容冲突 / add-add / 二进制)。modify/delete 类缺了
/// 被删那一侧的 blob,git 无从重放,报 "does not have all necessary versions" ——
/// 不预判类型,让 git 自己裁决,只把它的错误翻译成用户能懂的话。
pub(crate) fn unresolve(repo: &Repo, path: &Path) -> Result<(), Error> {
    repo.with_write_lock(|| {
        let p = path_str(path)?;
        let stages = file_stages(repo, &p, "--resolve-undo")?;
        // 没有撤销记录时 checkout -m 仍可成功,却只会用暂存内容覆盖工作区。
        if stages.iter().all(Option::is_none) {
            return Err(Error::Precondition(format!(
                "「{p}」已无冲突撤销记录，请刷新冲突列表"
            )));
        }
        // 指针和符号链接不能按文本重放,只恢复原冲突的索引条目。
        if stages
            .iter()
            .flatten()
            .any(|s| matches!(s.mode.as_str(), "160000" | "120000"))
        {
            repo.git(&["update-index", "--unresolve", &p])?;
            return Ok(());
        }
        // 固定 C locale:下面按 stderr 原文识别"缺版本",本地化的 git 会输出译文。
        let out = repo.git_checked_env(
            &["--literal-pathspecs", "checkout", "-m", "--", &p],
            &[("LC_ALL", "C")],
        )?;
        if out.success {
            return Ok(());
        }
        if out.stderr.contains("does not have all necessary versions") {
            return Err(Error::Precondition(
                "该文件是「一侧修改、一侧删除」类冲突,git 缺少被删那一侧的版本,无法恢复冲突态。\
                 如需改主意,只能放弃整合后重来。"
                    .into(),
            ));
        }
        Err(Error::Git {
            args: vec!["checkout".into(), "-m".into(), "--".into(), p],
            code: out.code,
            stderr: out.stderr,
        })
    })
}

fn path_str(path: &Path) -> Result<String, Error> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| Error::Parse("路径含非法字符".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_conflicts_handles_zdiff3_and_2way() {
        let z = "h\n<<<<<<< HEAD\no\n||||||| base\nb\n=======\nt\n>>>>>>> feat\nz\n";
        assert_eq!(
            parse_conflicts(z),
            vec![
                Segment::Clean("h\n".into()),
                Segment::Conflict(ConflictHunk {
                    ours: "o\n".into(),
                    base: "b\n".into(),
                    theirs: "t\n".into(),
                }),
                Segment::Clean("z\n".into()),
            ]
        );

        let two = "h\n<<<<<<< HEAD\no\n=======\nt\n>>>>>>> feat\nz\n";
        assert_eq!(
            parse_conflicts(two),
            vec![
                Segment::Clean("h\n".into()),
                Segment::Conflict(ConflictHunk {
                    ours: "o\n".into(),
                    base: "".into(),
                    theirs: "t\n".into(),
                }),
                Segment::Clean("z\n".into()),
            ]
        );
    }

    #[test]
    fn parse_conflicts_preserves_literal_marker_in_context() {
        let text = concat!(
            "a\n",
            "<<<<<<< literal context\n",
            "keep\n",
            "<<<<<<< HEAD\n",
            "OURS\n",
            "||||||| base\n",
            "BASE\n",
            "=======\n",
            "THEIRS\n",
            ">>>>>>> feat\n",
        );
        let segs = parse_conflicts(text);
        let rebuilt = rebuild(&segs, &[Choice::Theirs]);
        assert_eq!(rebuilt, "a\n<<<<<<< literal context\nkeep\nTHEIRS\n");
    }

    #[test]
    fn parse_conflicts_keeps_unclosed_marker_as_clean() {
        let text = "a\n<<<<<<< not closed\nline2\n";
        assert_eq!(parse_conflicts(text), vec![Segment::Clean(text.into())]);
    }
}

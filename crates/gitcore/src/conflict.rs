use crate::{Error, Repo};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 一个冲突文件的类型,决定用哪种解决 UI。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ConflictKind {
    /// 两边都改了内容(stage 1/2/3 齐全,文本) → 三栏逐块解决。
    BothModified,
    /// 本地改、对方删(stage 1+2,无 3) → 保留改动 / 接受删除。
    ModifyDelete,
    /// 对方改、本地删(stage 1+3,无 2) → 保留对方 / 接受删除。
    DeleteModify,
    /// 两边都新增同一路径(stage 2+3,无 base) → 三栏(base 段空)。
    AddAdd,
    /// 二进制或非 UTF-8 内容冲突(任一 stage blob 含 NUL 或非合法 UTF-8) → 取 ours / theirs 整份。
    Binary,
    /// 子模块 gitlink(160000)指针冲突 → 取 ours / theirs。
    Submodule,
    /// 符号链接(120000)冲突 → 取 ours / theirs。
    Symlink,
    /// 仅本地新增(stage 2,如 rename/rename 或 D/F) → 保留 / 删除。
    AddedByUs,
    /// 仅对方新增(stage 3,如 rename/rename 或 D/F) → 保留 / 删除。
    AddedByThem,
    /// 双方均删除或重命名离去(仅 stage 1,如 rename/rename 源路径) → 确认删除。
    BothDeleted,
}

/// 一个冲突文件及其类型。
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ConflictFile {
    pub path: PathBuf,
    pub kind: ConflictKind,
}

/// 一个冲突文件的三个版本(三路合并的输入)。
#[derive(Debug, Clone)]
pub struct ThreeVersions {
    /// 共同祖先(stage 1);新增-新增冲突时为 None。
    pub base: Option<String>,
    /// 当前分支版本(stage 2,ours)。
    pub ours: Option<String>,
    /// 合入分支版本(stage 3,theirs)。
    pub theirs: Option<String>,
}

/// 列出当前所有冲突文件。
///
/// 必须走 `-z`:不加时 git 按 `core.quotePath`(默认 true)把非 ASCII 路径转义成
/// `"\344\270\255..."`,中文 / 带空格路径会解析成一个根本不存在的名字,
/// 后续所有按路径下发的 resolve 命令全部失配。
pub fn conflicted_files(repo: &Repo) -> Result<Vec<PathBuf>, Error> {
    let out = repo.git(&["diff", "--name-only", "--diff-filter=U", "-z"])?;
    Ok(out
        .split('\0')
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// 取某个冲突文件的三个版本原文;某阶段不存在则为 None。
///
/// 直接从暂存区的三个阶段取,而非解析文件里的 `<<<<<<<` 标记——
/// 这是三栏合并 UI 的数据来源。
pub fn three_versions(repo: &Repo, path: &Path) -> Result<ThreeVersions, Error> {
    let p = path.to_string_lossy();
    Ok(ThreeVersions {
        base: show_stage(repo, 1, &p)?,
        ours: show_stage(repo, 2, &p)?,
        theirs: show_stage(repo, 3, &p)?,
    })
}

fn show_stage_bytes(repo: &Repo, stage: u8, path: &str) -> Result<Option<Vec<u8>>, Error> {
    let out = repo.git_checked_bytes(&["show", &format!(":{stage}:{path}")])?;
    Ok(out.success.then_some(out.stdout))
}

fn show_stage(repo: &Repo, stage: u8, path: &str) -> Result<Option<String>, Error> {
    let Some(bytes) = show_stage_bytes(repo, stage, path)? else {
        return Ok(None);
    };
    if bytes.contains(&0) {
        return Err(Error::Precondition(
            "文件含二进制内容，请使用「接受您的/他们的」整文件取舍".into(),
        ));
    }
    String::from_utf8(bytes).map(Some).map_err(|_| {
        Error::Precondition("文件含非 UTF-8 编码，请使用「接受您的/他们的」整文件取舍".into())
    })
}

/// 列出冲突文件并按类型分类(决定用哪种解决 UI)。
///
/// 用 `ls-files -u` 的 stage 集合与 mode 判别类型,比解析文件标记可靠——modify/delete、
/// 二进制、子模块、符号链接、rename/rename 等没有 `<<<<<<<` 标记,只看标记会误判成"无冲突"。
pub fn classify_conflicts(repo: &Repo) -> Result<Vec<ConflictFile>, Error> {
    let out = repo.git(&["ls-files", "-u", "-z"])?;
    // path -> [stage1_mode, stage2_mode, stage3_mode] (1=base,2=ours,3=theirs)。
    let mut stages: BTreeMap<String, [Option<String>; 3]> = BTreeMap::new();
    for entry in out.split('\0').filter(|e| !e.is_empty()) {
        // 每条形如 "<mode> <sha> <stage>\t<path>"。
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let Some(mode) = fields.next() else {
            continue;
        };
        let _sha = fields.next();
        let stage = fields.next().and_then(|s| s.parse::<usize>().ok());
        if let Some(st) = stage.filter(|s| (1..=3).contains(s)) {
            stages.entry(path.to_string()).or_default()[st - 1] = Some(mode.to_string());
        }
    }

    let mut files = Vec::new();
    for (path, [base, ours, theirs]) in stages {
        let has_mode = |m: &str| {
            base.as_deref() == Some(m)
                || ours.as_deref() == Some(m)
                || theirs.as_deref() == Some(m)
        };
        let kind = match (base.is_some(), ours.is_some(), theirs.is_some()) {
            // 两边都在(both-modified 或 add/add):依次识别 gitlink / symlink / 二进制或非 UTF-8 / 文本。
            (has_base, true, true) => {
                if has_mode("160000") {
                    ConflictKind::Submodule
                } else if has_mode("120000") {
                    ConflictKind::Symlink
                } else if is_binary_or_non_utf8_conflict(repo, &path)? {
                    ConflictKind::Binary
                } else if has_base {
                    ConflictKind::BothModified
                } else {
                    ConflictKind::AddAdd
                }
            }
            (true, true, false) => ConflictKind::ModifyDelete,
            (true, false, true) => ConflictKind::DeleteModify,
            (false, true, false) => ConflictKind::AddedByUs,
            (false, false, true) => ConflictKind::AddedByThem,
            (true, false, false) => ConflictKind::BothDeleted,
            // 理论上不可达(至少有一个 stage 存在),安全归类避免误走文本解析。
            (false, false, false) => ConflictKind::BothDeleted,
        };
        files.push(ConflictFile {
            path: PathBuf::from(path),
            kind,
        });
    }
    Ok(files)
}

/// 任一可用 stage blob 含 NUL 字节或不是合法 UTF-8 即判为 Binary(避免单侧文本误判或静默 lossy 替换)。
fn is_binary_or_non_utf8_conflict(repo: &Repo, path: &str) -> Result<bool, Error> {
    for stage in [2u8, 3, 1] {
        if let Some(blob) = show_stage_bytes(repo, stage, path)? {
            if blob.contains(&0) || std::str::from_utf8(&blob).is_err() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

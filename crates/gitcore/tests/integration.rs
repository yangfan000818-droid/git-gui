//! gitcore 集成测试:在临时 git 仓库上验证真实行为。
//! 每个测试自建临时 repo、用完即删。

use gitcore::{
    CancelToken, ConflictKind, FileState, IntegrationKind, IntegrationStrategy, PendingConflicts,
    RebaseAction, RebaseItem, RegionKind, Repo, Side, SwitchOutcome, UpdateOptions, UpdateOutcome,
};
use std::path::{Path, PathBuf};
use std::process::Command;

fn unique_dir(tag: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "gitcore-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &PathBuf, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?} failed in {dir:?}");
}

fn init_repo(tag: &str) -> PathBuf {
    let dir = unique_dir(tag);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    dir
}

fn bare_remote(tag: &str) -> PathBuf {
    let dir = unique_dir(tag);
    git(&dir, &["init", "--bare", "-q", "-b", "main"]);
    dir
}

fn clone(remote: &Path, tag: &str) -> PathBuf {
    let dir = unique_dir(tag);
    git(&dir, &["clone", "-q", remote.to_str().unwrap(), "."]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    dir
}

fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).unwrap();
}

fn commit_all(dir: &PathBuf, msg: &str) {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", msg]);
}

fn cleanup(dirs: &[&PathBuf]) {
    for d in dirs {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn workspace_discovery_stops_at_roots_and_accepts_worktree_files() {
    let base = unique_dir("workspace-discovery");
    assert!(gitcore::discover_project(&base)
        .unwrap_err()
        .to_string()
        .contains("未找到 Git 仓库"));
    let first = base.join("team").join("web");
    std::fs::create_dir_all(&first).unwrap();
    git(&first, &["init", "-q", "-b", "main"]);
    git(&first, &["config", "user.email", "t@t"]);
    git(&first, &["config", "user.name", "t"]);
    write(&first, "f.txt", "base");
    commit_all(&first, "base");
    git(&first, &["init", "-q", "nested"]);
    git(&base, &["init", "-q", "node_modules/ignored"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&first, base.join("alias")).unwrap();
    let single = gitcore::discover_project(&base).unwrap();
    assert!(single.roots.is_empty());
    assert_eq!(single.path, first);
    let second = base.join("另一个工作树");
    git(
        &first,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            second.to_str().unwrap(),
        ],
    );
    let project = gitcore::discover_project(&base).unwrap();
    assert_eq!(project.path, base);
    assert_eq!(project.roots.len(), 2);
    assert_eq!(
        project.roots[0].name,
        Path::new("team").join("web").to_string_lossy()
    );
    assert_eq!(project.roots[1].path, second);
    let (git_dir, common_dir) = Repo::open(&second).unwrap().git_directories().unwrap();
    assert!(git_dir.join("HEAD").is_file());
    assert_ne!(git_dir, common_dir);
    assert_eq!(
        common_dir.canonicalize().unwrap(),
        first.join(".git").canonicalize().unwrap()
    );
    let src = first.join("src");
    std::fs::create_dir(&src).unwrap();
    assert_eq!(
        gitcore::discover_project(&src)
            .unwrap()
            .path
            .canonicalize()
            .unwrap(),
        first.canonicalize().unwrap()
    );
    assert!(gitcore::discover_project(&first).unwrap().roots.is_empty());
    let opts = UpdateOptions::default();
    assert!(matches!(
        Repo::open(&first)
            .unwrap()
            .update_workspace_root(&opts)
            .unwrap(),
        gitcore::SubmoduleUpdate::SkippedNoUpstream
    ));
    assert!(matches!(
        Repo::open(&second)
            .unwrap()
            .update_workspace_root(&opts)
            .unwrap(),
        gitcore::SubmoduleUpdate::SkippedDetached
    ));
    assert!(!base.join(".git").exists());
    cleanup(&[&base]);
}

#[test]
fn workspace_submodules_keep_nested_paths_and_independent_state() {
    let base = unique_dir("workspace-modules");
    let dep = init_repo("workspace-dep");
    let module = init_repo("workspace-module");
    write(&dep, "shared.txt", "original");
    commit_all(&dep, "shared");
    let add_submodule = |parent: &PathBuf, source: &Path, path: &str| {
        git(
            parent,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source.to_str().unwrap(),
                path,
            ],
        );
        commit_all(parent, "link");
    };
    let nested = "shared 组件";
    let rel = "submodules/api";
    add_submodule(&module, &dep, nested);
    for name in ["admin", "customer"] {
        let root = base.join(name);
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "test"]);
        git(&root, &["config", "user.email", "t@t"]);
        add_submodule(&root, &module, rel);
    }
    let project = gitcore::discover_project(&base).unwrap();
    assert_eq!(project.roots.len(), 2);
    let admin = &project.roots[0].path;
    let customer = &project.roots[1].path;
    git(
        admin,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--recursive",
        ],
    );
    write(&admin.join(rel).join(nested), "shared.txt", "modified");

    let left = Repo::open(admin).unwrap();
    let right = Repo::open(customer).unwrap();
    let state = left.status().unwrap();
    let api = &state.submodules[0];
    assert_eq!(api.path, Path::new(rel));
    let child = &api.snapshot.as_ref().unwrap().submodules[0];
    assert_eq!(child.path, Path::new(nested));
    assert_eq!(child.status, gitcore::SubmoduleStatus::Dirty);
    assert_eq!(
        child.snapshot.as_ref().unwrap().files[0].path,
        Path::new("shared.txt")
    );
    let other = right
        .status()
        .unwrap()
        .submodules
        .remove(0)
        .snapshot
        .unwrap();
    assert_eq!(
        other.submodules[0].status,
        gitcore::SubmoduleStatus::Uninitialized
    );
    assert!(other.submodules[0].snapshot.is_none());
    let missing = Repo::open(customer.join(rel)).unwrap();
    assert!(Repo::open(customer.join(rel).join(nested)).is_err());
    assert!(missing
        .update_submodule_on_branch(Path::new(nested), &UpdateOptions::default())
        .is_err());
    assert_eq!(
        left.log_multi_root_topology(&Default::default())
            .unwrap()
            .roots
            .len(),
        3
    );
    assert_eq!(
        right
            .log_multi_root_topology(&Default::default())
            .unwrap()
            .roots
            .len(),
        2
    );
    cleanup(&[&base, &dep, &module]);
}

#[test]
fn workspace_same_paths_and_shared_history_keep_their_own_targets() {
    let base = unique_dir("workspace-pair");
    let remote = bare_remote("workspace-origin");
    let a = base.join("a");
    let b = base.join("b");
    for root in [&a, &b] {
        std::fs::create_dir(root).unwrap();
        git(root, &["clone", "-q", remote.to_str().unwrap(), "."]);
        git(root, &["config", "user.email", "t@t"]);
        git(root, &["config", "user.name", "t"]);
        if root == &a {
            write(root, "same.txt", "base");
            commit_all(root, "common");
            git(root, &["push", "-q", "-u", "origin", "main"]);
        }
    }
    let project = gitcore::discover_project(&base).unwrap();
    let roots = &project.roots;
    let left = Repo::open(&roots[0].path).unwrap();
    let right = Repo::open(&roots[1].path).unwrap();
    write(&a, "same.txt", "left");
    write(&b, "same.txt", "right");
    left.stage(&[Path::new("same.txt")]).unwrap();
    assert!(right.staged_diff().unwrap().is_empty());
    left.commit(&gitcore::CommitOptions {
        message: "only left".into(),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(left.push().unwrap(), gitcore::PushOutcome::Success);
    assert_eq!(
        std::fs::read_to_string(b.join("same.txt")).unwrap(),
        "right"
    );
    git(&b, &["branch", "only-right"]);
    let filter = gitcore::LogOptions {
        branch: Some("only-right".into()),
        ..Default::default()
    };
    let filtered = gitcore::log_roots_topology(roots, &filter).unwrap();
    assert_eq!(filtered.commits.len(), 1);
    assert_eq!(filtered.commits[0].repo_index, 1);
    let entries = gitcore::log_roots(roots, &filter).unwrap().entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].repo_path, b.to_string_lossy());
    let update = right
        .update_workspace_root(&UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(update, gitcore::SubmoduleUpdate::StashConflict { repo_path, .. } if repo_path == b)
    );
    assert!(left.status().unwrap().conflicted.is_empty());
    let graph = gitcore::log_roots_topology(roots, &Default::default()).unwrap();
    assert_eq!(graph.roots.len(), 2);
    for root in roots {
        assert!(graph
            .commits
            .iter()
            .any(|c| c.repo_label == root.name && c.entry.message == "common"));
    }
    cleanup(&[&base, &remote]);
}

#[test]
fn workspace_single_history_uses_branch_tip_when_tag_has_same_name() {
    let dir = init_repo("workspace-single-tag");
    write(&dir, "v1", "before");
    commit_all(&dir, "tagged");
    git(&dir, &["tag", "v1"]);
    write(&dir, "v1", "after");
    commit_all(&dir, "branch tip");
    git(&dir, &["branch", "v1"]);
    let repo = Repo::open(&dir).unwrap();
    assert!(repo.branches().unwrap().iter().any(|b| b.name == "v1"));
    let log = repo
        .log_topology(&gitcore::LogOptions {
            branch: Some("v1".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(log.commits[0].entry.message, "branch tip");
    let undo = repo.delete_branch("v1").unwrap();
    repo.undo(&undo).unwrap();
    assert_eq!(
        git_out(&dir, &["rev-parse", "refs/heads/v1"]),
        head_sha(&dir)
    );
    cleanup(&[&dir]);
}

#[test]
fn workspace_log_matches_only_local_branches_and_keeps_healthy_roots() {
    let a = init_repo("workspace-docs-a");
    write(&a, "docs", "base");
    commit_all(&a, "shared");
    let b = clone(&a, "workspace-docs-b");
    let roots = [
        gitcore::RepoConfig {
            name: "a".into(),
            path: a.clone(),
        },
        gitcore::RepoConfig {
            name: "b".into(),
            path: b.clone(),
        },
    ];
    let page = gitcore::log_roots_topology(
        &roots,
        &gitcore::LogOptions {
            skip: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page.anchor.as_ref(), Some(&page.commits[0].entry.full_sha));
    assert_eq!(page.anchor_repo_path.as_deref(), a.to_str());
    assert_eq!(page.commits[0].repo_path, b.to_string_lossy());

    // 两仓都有 docs 文件,只有 b 存在同名分支。a 的同名标签也不能命中。
    git(&b, &["branch", "docs"]);
    let filter = gitcore::LogOptions {
        branch: Some("docs".into()),
        ..Default::default()
    };
    for with_tag in [false, true] {
        if with_tag {
            git(&a, &["tag", "docs"]);
        }
        let graph = gitcore::log_roots_topology(&roots, &filter).unwrap();
        assert_eq!(graph.commits.len(), 1);
        assert_eq!(graph.commits[0].repo_index, 1);
        assert!(graph.warnings.is_empty());
        let list = gitcore::log_roots(&roots, &filter).unwrap();
        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.entries[0].repo_index, 1);
        assert_eq!(list.roots[0].index, 1);
    }
    cleanup(&[&a]);
    let graph = gitcore::log_roots_topology(&roots, &Default::default()).unwrap();
    assert_eq!(graph.roots.len(), 1);
    assert_eq!(graph.commits[0].repo_index, 1);
    assert_eq!(graph.warnings.len(), 1);
    let list = gitcore::log_roots(&roots, &Default::default()).unwrap();
    assert_eq!(list.entries[0].repo_index, 1);
    assert_eq!(list.warnings.len(), 1);
    cleanup(&[&b]);
    assert!(gitcore::log_roots_topology(&roots, &Default::default()).is_err());
}

#[test]
fn workspace_push_checks_submodule_and_rejects_a_stale_target() {
    let parent_remote = bare_remote("workspace-parent-origin");
    let parent = clone(&parent_remote, "workspace-parent");
    let child_remote = bare_remote("workspace-child-origin");
    let child = clone(&child_remote, "workspace-child");
    write(&child, "file", "base");
    commit_all(&child, "initial");
    git(&child, &["push", "-q", "-u", "origin", "main"]);
    git(
        &parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            child_remote.to_str().unwrap(),
            "module",
        ],
    );
    commit_all(&parent, "link");
    git(&parent, &["push", "-q", "-u", "origin", "main"]);
    let original = git_out(&parent_remote, &["rev-parse", "HEAD"]);
    let module = parent.join("module");
    git(&module, &["config", "user.name", "t"]);
    git(&module, &["config", "user.email", "t@t"]);
    git(&module, &["checkout", "-q", "--detach"]);
    write(&module, "file", "unpublished");
    commit_all(&module, "local only");
    commit_all(&parent, "updated link");
    let repo = Repo::open(&parent).unwrap();
    assert_eq!(
        Repo::open(&module).unwrap().push().unwrap(),
        gitcore::PushOutcome::NoUpstream
    );
    assert!(repo.push().is_err());
    assert!(repo
        .push_streaming(false, &mut |_| {}, &CancelToken::default())
        .is_err());
    assert_eq!(git_out(&parent_remote, &["rev-parse", "HEAD"]), original);
    git(&module, &["push", "-q", "origin", "HEAD:main"]);
    assert_eq!(repo.push().unwrap(), gitcore::PushOutcome::Success);

    write(&parent, "pending.txt", "parent");
    git(&parent, &["add", "pending.txt"]);
    git(&parent, &["submodule", "deinit", "--", "module"]);
    assert!(Repo::open(&module).is_err());
    assert_eq!(
        git_out(&parent, &["diff", "--cached", "--name-only"]),
        "pending.txt"
    );
    cleanup(&[&parent, &parent_remote, &child, &child_remote]);
}

#[test]
fn workspace_update_resumes_existing_conflict_on_the_same_root() {
    let (a, remote, b) = setup_conflict("workspace-merge");
    let repo = Repo::open(&b).unwrap();
    for _ in 0..2 {
        let outcome = repo
            .update_workspace_root(&UpdateOptions::default())
            .unwrap();
        assert!(
            matches!(outcome, gitcore::SubmoduleUpdate::Conflicted { repo_path, files, .. }
            if repo_path == b && files == [PathBuf::from("f.txt")])
        );
    }
    assert!(Repo::open(&a)
        .unwrap()
        .status()
        .unwrap()
        .conflicted
        .is_empty());
    cleanup(&[&a, &remote, &b]);
}

#[test]
fn cancellable_workspace_and_submodule_updates_abort_when_cancelled() {
    let dir = init_repo("cancellable-update");
    let repo = Repo::open(&dir).unwrap();
    let cancel = CancelToken::default();
    cancel.cancel();

    let err = repo
        .update_workspace_root_cancellable(&UpdateOptions::default(), &cancel)
        .unwrap_err();
    assert!(matches!(err, gitcore::Error::Cancelled));
    assert_eq!(err.to_string(), "操作已取消");

    let err = repo
        .update_submodule_on_branch_cancellable(
            Path::new("sub"),
            &UpdateOptions::default(),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(err, gitcore::Error::Cancelled));
    assert_eq!(err.to_string(), "操作已取消");

    cleanup(&[&dir]);
}

#[test]
fn clean_repo_reports_branch_and_not_dirty() {
    let dir = init_repo("clean");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let st = Repo::open(&dir).unwrap().status().unwrap();
    assert_eq!(st.branch.as_deref(), Some("main"));
    assert!(!st.dirty, "刚提交完应当干净");
    assert_eq!((st.ahead, st.behind), (0, 0));
    assert!(st.upstream.is_none(), "没设 remote 不应有 upstream");

    cleanup(&[&dir]);
}

#[test]
fn uncommitted_change_makes_repo_dirty() {
    let dir = init_repo("dirty");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");
    write(&dir, "a.txt", "changed");

    assert!(
        Repo::open(&dir).unwrap().status().unwrap().dirty,
        "改了未提交应当 dirty"
    );

    cleanup(&[&dir]);
}

// 回归:路径含引号 / 反斜杠 / TAB 时,status 必须拿到逐字路径。
// core.quotePath=false 只挡住非 ASCII 的转义,这几类字符照样会被 C 风格加引号
// (`"back\\slash.txt"`),前端拿着这种名字既 diff 不了也暂存不了。
// 这些字符在 Windows 上非法,故只在类 Unix 上跑(CI 的 cargo test 也只在 ubuntu)。
#[cfg(not(windows))]
#[test]
fn status_keeps_paths_with_quote_backslash_and_tab() {
    let dir = init_repo("weirdpath");
    write(&dir, "seed.txt", "x");
    commit_all(&dir, "init");
    let weird = ["has\"quote.txt", "back\\slash.txt", "tab\there.txt"];
    for name in weird {
        write(&dir, name, "content");
    }

    let st = Repo::open(&dir).unwrap().status().unwrap();
    let names: Vec<&Path> = st.files.iter().map(|f| f.path.as_path()).collect();
    for name in weird {
        assert!(
            names.contains(&Path::new(name)),
            "status 应原样返回 {name:?},实际 {names:?}"
        );
    }

    cleanup(&[&dir]);
}

// 回归:AD(暂存新增后删除)、MD(暂存修改后删除)、.A(`git add -N`)曾被 status 丢弃,
// 只剩这类改动时仓库还被判为干净。
#[test]
fn status_keeps_staged_then_deleted_and_intent_to_add() {
    let dir = init_repo("xy-combos");
    write(&dir, "md.txt", "v1");
    commit_all(&dir, "init");
    write(&dir, "ad.txt", "new");
    write(&dir, "md.txt", "v2");
    git(&dir, &["add", "ad.txt", "md.txt"]);
    std::fs::remove_file(dir.join("ad.txt")).unwrap();
    std::fs::remove_file(dir.join("md.txt")).unwrap();
    write(&dir, "ita.txt", "x");
    git(&dir, &["add", "-N", "ita.txt"]);

    let st = Repo::open(&dir).unwrap().status().unwrap();
    let state_of = |name: &str| {
        st.files
            .iter()
            .find(|f| f.path == Path::new(name))
            .map(|f| f.state)
    };
    assert!(st.dirty, "有改动不应判为干净");
    assert_eq!(state_of("ad.txt"), Some(FileState::StagedAndModified));
    assert_eq!(state_of("md.txt"), Some(FileState::StagedAndModified));
    assert_eq!(state_of("ita.txt"), Some(FileState::Modified));

    cleanup(&[&dir]);
}

// 回归:git 默认 core.quotePath=true 会把 diff 头里的非 ASCII 路径转义成
// `"b/\344..."`,unstaged_diff 曾把这串字面量当路径返回。测试显式打开 quotePath,
// 不受本机全局配置影响。
#[test]
fn unstaged_diff_keeps_non_ascii_paths() {
    let dir = init_repo("diff-quotepath");
    git(&dir, &["config", "core.quotePath", "true"]);
    let tracked = "\u{4e2d}\u{6587}.txt";
    let untracked = "\u{65b0}\u{6587}\u{4ef6}.txt";
    write(&dir, tracked, "a\n");
    commit_all(&dir, "init");
    write(&dir, tracked, "b\n");
    write(&dir, untracked, "c\n");

    let files = Repo::open(&dir).unwrap().unstaged_diff().unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec![tracked, untracked]);

    cleanup(&[&dir]);
}

// 回归:路径含 `"` `\` 时 git 无论 quotePath 都会加引号。已跟踪改动曾返回转义串,
// 未跟踪文件读盘失败被静默丢弃。这些字符在 Windows 上非法,故只在类 Unix 上跑。
#[cfg(not(windows))]
#[test]
fn unstaged_diff_keeps_paths_with_quote_and_backslash() {
    let dir = init_repo("diff-weirdpath");
    let tracked = "has\"quote.txt";
    let untracked = "back\\slash.txt";
    write(&dir, tracked, "a\n");
    commit_all(&dir, "init");
    write(&dir, tracked, "b\n");
    write(&dir, untracked, "c\n");

    let repo = Repo::open(&dir).unwrap();
    let files = repo.unstaged_diff().unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec![tracked, untracked]);

    // 未跟踪文件按 hunk 暂存(git apply --cached)也要能用。
    let ut = files.iter().find(|f| f.path == untracked).unwrap();
    repo.stage_hunk(ut, &ut.hunks[0]).unwrap();
    assert!(repo
        .staged_diff()
        .unwrap()
        .iter()
        .any(|f| f.path == untracked));

    cleanup(&[&dir]);
}

// 回归:用户配置了 diff.external(如 difftastic)时,`git diff` 会改走外部工具,
// 输出不再是 unified diff,Changes 视图解析不出任何 hunk。
#[test]
fn unstaged_diff_ignores_external_diff_tool() {
    let dir = init_repo("diff-external");
    write(&dir, "a.txt", "a\n");
    commit_all(&dir, "init");
    git(&dir, &["config", "diff.external", "echo"]);
    write(&dir, "a.txt", "b\n");

    let repo = Repo::open(&dir).unwrap();
    let files = repo.unstaged_diff().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].hunks.len(), 1, "应解析出原生 unified diff 的 hunk");
    assert!(repo
        .file_unstaged_diff(Path::new("a.txt"))
        .unwrap()
        .is_some());

    cleanup(&[&dir]);
}

#[test]
fn execute_update_fast_forwards_when_behind() {
    // a 先建仓推到裸库;b 克隆后,a 再推一个提交 → b 落后 1。
    let a = init_repo("ff-a");
    write(&a, "f.txt", "1");
    commit_all(&a, "c1");

    let remote = bare_remote("ff-remote");
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);

    let b = clone(&remote, "ff-b"); // 拿到 c1,track origin/main

    write(&a, "f.txt", "2");
    commit_all(&a, "c2");
    git(&a, &["push", "-q", "origin", "main"]);

    let outcome = Repo::open(&b)
        .unwrap()
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::FastForwarded { commits: 1 }),
        "落后 1 应快进 1,实际 {outcome:?}"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn parse_and_rebuild_roundtrip() {
    use gitcore::{parse_conflicts, rebuild, Choice};
    let text =
        "line1\n<<<<<<< HEAD\nY\n||||||| base\nline2\n=======\nX\n>>>>>>> origin/main\nline3\n";
    let segs = parse_conflicts(text);
    assert_eq!(rebuild(&segs, &[Choice::Theirs]), "line1\nX\nline3\n");
    assert_eq!(rebuild(&segs, &[Choice::Ours]), "line1\nY\nline3\n");
    assert_eq!(rebuild(&segs, &[Choice::Base]), "line1\nline2\nline3\n");
}

#[test]
fn magic_classifies_hunks() {
    use gitcore::{ConflictHunk, Resolution};
    let only_theirs = ConflictHunk {
        ours: "x\n".into(),
        base: "x\n".into(),
        theirs: "y\n".into(),
    };
    assert_eq!(only_theirs.magic(), Resolution::AutoTheirs);
    let only_ours = ConflictHunk {
        ours: "y\n".into(),
        base: "x\n".into(),
        theirs: "x\n".into(),
    };
    assert_eq!(only_ours.magic(), Resolution::AutoOurs);
    let both = ConflictHunk {
        ours: "a\n".into(),
        base: "x\n".into(),
        theirs: "b\n".into(),
    };
    assert_eq!(both.magic(), Resolution::NeedsUser);
}

#[test]
fn refine_whole_block_single_side_auto_resolved() {
    use gitcore::{ConflictHunk, Segment};
    // 整块只有 ours 改 → 行级魔法棒全自动,无残留冲突。
    let h = ConflictHunk {
        ours: "a\nB\nc\n".into(),
        base: "a\nb\nc\n".into(),
        theirs: "a\nb\nc\n".into(),
    };
    assert_eq!(h.refine(), vec![Segment::AutoResolved("a\nB\nc\n".into())]);
}

#[test]
fn refine_splits_inner_single_sides() {
    use gitcore::{ConflictHunk, Segment};
    // git 圈成一块,但行级看:行1 单边 ours、行2 真冲突、行3 单边 theirs。
    let h = ConflictHunk {
        ours: "A\nB\n4\n".into(),
        base: "2\n3\n4\n".into(),
        theirs: "2\nC\nD\n".into(),
    };
    assert_eq!(
        h.refine(),
        vec![
            Segment::AutoResolved("A\n".into()),
            Segment::Conflict(ConflictHunk {
                ours: "B\n".into(),
                base: "3\n".into(),
                theirs: "C\n".into(),
            }),
            Segment::AutoResolved("D\n".into()),
        ]
    );
}

#[test]
fn refine_keeps_real_conflict_for_user() {
    use gitcore::{ConflictHunk, Segment};
    // 同一行两边都改 → 仍需人工,只剩中间一行冲突。
    let h = ConflictHunk {
        ours: "a\nX\nc\n".into(),
        base: "a\nb\nc\n".into(),
        theirs: "a\nY\nc\n".into(),
    };
    assert_eq!(
        h.refine(),
        vec![
            Segment::AutoResolved("a\n".into()),
            Segment::Conflict(ConflictHunk {
                ours: "X\n".into(),
                base: "b\n".into(),
                theirs: "Y\n".into(),
            }),
            Segment::AutoResolved("c\n".into()),
        ]
    );
}

#[test]
fn read_conflict_applies_line_level_magic() {
    use gitcore::{Choice, Segment};
    let dir = init_repo("linemagic");
    write(&dir, "x.txt", "init\n");
    commit_all(&dir, "i");
    // 手写一个 git 真实会产生的 zdiff3 冲突块:行1 单边 ours、行3 单边 theirs。
    let conflicted =
        "<<<<<<< ours\nA\nB\n4\n||||||| base\n2\n3\n4\n=======\n2\nC\nD\n>>>>>>> theirs\n";
    write(&dir, "x.txt", conflicted);

    let repo = Repo::open(&dir).unwrap();
    let segs = repo.read_conflict(&PathBuf::from("x.txt")).unwrap();

    // 行级魔法棒应自动解掉首尾单边行,只把中间一行留作冲突。
    let conflicts: Vec<_> = segs
        .iter()
        .filter_map(|s| match s {
            Segment::Conflict(h) => Some(h),
            _ => None,
        })
        .collect();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].base, "3\n");

    // 无论冲突行选哪边,单边行(A、D)都固定保留。
    assert_eq!(gitcore::rebuild(&segs, &[Choice::Theirs]), "A\nC\nD\n");
    assert_eq!(gitcore::rebuild(&segs, &[Choice::Ours]), "A\nB\nD\n");

    cleanup(&[&dir]);
}

// 造一个两边改同一行的真冲突;返回 (a, remote, b),b 处于冲突待解决。
fn setup_conflict(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let a = init_repo(&format!("{tag}-a"));
    write(&a, "f.txt", "1\n2\n3\n");
    commit_all(&a, "base");
    let remote = bare_remote(&format!("{tag}-remote"));
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);

    let b = clone(&remote, &format!("{tag}-b"));

    write(&a, "f.txt", "1\nX\n3\n");
    commit_all(&a, "a-change");
    git(&a, &["push", "-q", "origin", "main"]);

    write(&b, "f.txt", "1\nY\n3\n");
    commit_all(&b, "b-change");
    (a, remote, b)
}

#[test]
fn merge_conflict_resolve_and_continue() {
    let (a, remote, b) = setup_conflict("cf");
    let repo = Repo::open(&b).unwrap();

    let (files, autostash) = match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::Conflicted { files, autostash } => (files, autostash),
        other => panic!("应当冲突,实际 {other:?}"),
    };
    assert_eq!(files, vec![PathBuf::from("f.txt")]);

    let segs = repo.read_conflict(&files[0]).unwrap();
    let hunks: Vec<_> = segs
        .iter()
        .filter_map(|s| match s {
            gitcore::Segment::Conflict(h) => Some(h),
            _ => None,
        })
        .collect();
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].magic(), gitcore::Resolution::NeedsUser);

    let resolved = gitcore::rebuild(&segs, &[gitcore::Choice::Theirs]);
    repo.resolve_file(&files[0], &resolved).unwrap();

    assert!(matches!(
        repo.continue_update(autostash, true).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nX\n3\n"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn merge_conflict_can_be_aborted() {
    let (a, remote, b) = setup_conflict("ab");
    let repo = Repo::open(&b).unwrap();

    let autostash = match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::Conflicted { autostash, .. } => autostash,
        other => panic!("应当冲突,实际 {other:?}"),
    };

    repo.abort_update(autostash).unwrap();
    let st = repo.status().unwrap();
    assert!(!st.dirty, "abort 后应回到干净");
    assert!(st.conflicted.is_empty());
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nY\n3\n"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn resume_finds_pending_conflict_and_restores_autostash() {
    let (a, remote, b) = setup_conflict("rs");
    // 让 b 工作区脏(无关文件 g.txt),迫使 execute_update 先 autostash。
    write(&b, "g.txt", "dirty\n");

    let repo = Repo::open(&b).unwrap();
    let out = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    assert!(
        matches!(
            out,
            UpdateOutcome::Conflicted {
                autostash: Some(_),
                ..
            }
        ),
        "应冲突且有 autostash,实际 {out:?}"
    );

    // 模拟中断:丢弃上面返回的 autostash,重新打开仓库后扫描恢复。
    let repo2 = Repo::open(&b).unwrap();
    let PendingConflicts { files, autostash } = repo2
        .resume_conflicts()
        .unwrap()
        .expect("应检测到未完成的整合");
    assert_eq!(files, vec![PathBuf::from("f.txt")]);
    assert!(autostash.is_some(), "应扫回 autostash");

    // 解决 + 完成,确认 autostash 还原(g.txt 回来)。
    let segs = repo2.read_conflict(&files[0]).unwrap();
    let resolved = gitcore::rebuild(&segs, &[gitcore::Choice::Theirs]);
    repo2.resolve_file(&files[0], &resolved).unwrap();
    assert!(matches!(
        repo2.continue_update(autostash, true).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert_eq!(
        std::fs::read_to_string(b.join("g.txt")).unwrap(),
        "dirty\n",
        "autostash 应还原无关脏文件"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn rerere_replays_previous_resolution() {
    let (a, remote, b) = setup_conflict("rr");
    let repo = Repo::open(&b).unwrap();

    // 第一次:冲突 → 选 theirs 解决 → continue。rerere 记录解法。
    let (files, autostash) = match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::Conflicted { files, autostash } => (files, autostash),
        o => panic!("应冲突,实际 {o:?}"),
    };
    let segs = repo.read_conflict(&files[0]).unwrap();
    let resolved = gitcore::rebuild(&segs, &[gitcore::Choice::Theirs]);
    repo.resolve_file(&files[0], &resolved).unwrap();
    repo.continue_update(autostash, true).unwrap();

    // 撤销这次 merge,回到冲突前。
    git(&b, &["reset", "--hard", "HEAD~1"]);

    // 第二次:同样冲突 → rerere 重放 + 自动确认 → 无需人工,直接完成。
    match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::Resolved => {}
        o => panic!("rerere 应全自动解决,实际 {o:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nX\n3\n",
        "rerere 应重放上次 theirs 解法"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn rebase_conflict_resolve_and_continue() {
    let (a, remote, b) = setup_conflict("rb");
    let repo = Repo::open(&b).unwrap();
    let opts = UpdateOptions {
        strategy: IntegrationStrategy::Rebase,
        ignore_whitespace: true,
        ..Default::default()
    };

    let (files, autostash) = match repo.execute_update(&opts, &CancelToken::default()).unwrap() {
        UpdateOutcome::Conflicted { files, autostash } => (files, autostash),
        o => panic!("rebase 应产生冲突,实际 {o:?}"),
    };
    assert_eq!(files, vec![PathBuf::from("f.txt")]);

    // rebase 期间 HEAD 是被 replay 到的基(origin/main),
    // 所以 ours=远端(X)、theirs=本地提交(Y)——与 merge 相反。选 theirs 保留本地。
    let segs = repo.read_conflict(&files[0]).unwrap();
    let resolved = gitcore::rebuild(&segs, &[gitcore::Choice::Theirs]);
    repo.resolve_file(&files[0], &resolved).unwrap();

    assert!(matches!(
        repo.continue_update(autostash, true).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nY\n3\n",
        "rebase 选 theirs 应保留本地 Y"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn rebase_conflict_can_be_aborted() {
    let (a, remote, b) = setup_conflict("rba");
    let repo = Repo::open(&b).unwrap();
    let opts = UpdateOptions {
        strategy: IntegrationStrategy::Rebase,
        ignore_whitespace: true,
        ..Default::default()
    };

    let autostash = match repo.execute_update(&opts, &CancelToken::default()).unwrap() {
        UpdateOutcome::Conflicted { autostash, .. } => autostash,
        o => panic!("rebase 应产生冲突,实际 {o:?}"),
    };

    repo.abort_update(autostash).unwrap();
    let st = repo.status().unwrap();
    assert!(!st.dirty, "rebase abort 后应回到干净");
    assert!(st.conflicted.is_empty());
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nY\n3\n",
        "rebase abort 应保留本地 b-change"
    );

    cleanup(&[&a, &remote, &b]);
}

// 造一个能自动合并的分叉(a、b 改不同文件,无冲突);返回 (a, remote, b),b ahead=1 behind=1。
fn setup_divergent_no_conflict(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let a = init_repo(&format!("{tag}-a"));
    write(&a, "f.txt", "base\n");
    commit_all(&a, "base");
    let remote = bare_remote(&format!("{tag}-remote"));
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);

    let b = clone(&remote, &format!("{tag}-b"));

    write(&a, "a.txt", "from-a\n");
    commit_all(&a, "a-change");
    git(&a, &["push", "-q", "origin", "main"]);

    write(&b, "b.txt", "from-b\n");
    commit_all(&b, "b-change");
    (a, remote, b)
}

// 整合阶段意外失败(非冲突)时,autostash 必须被还原,不能把脏改动遗弃在 stash 里。
#[cfg(unix)]
#[test]
fn update_restores_autostash_when_integration_fails() {
    use std::os::unix::fs::PermissionsExt;
    let (a, remote, b) = setup_divergent_no_conflict("intfail");

    // 装一个必定失败的 pre-merge-commit hook:自动合并能完成,但创建 merge commit 前被拒。
    write(&b, ".git/hooks/pre-merge-commit", "#!/bin/sh\nexit 1\n");
    let hook = b.join(".git/hooks/pre-merge-commit");
    let mut perm = std::fs::metadata(&hook).unwrap().permissions();
    perm.set_mode(0o755);
    std::fs::set_permissions(&hook, perm).unwrap();

    // 工作区弄脏(无关 untracked 文件)→ 触发 autostash。
    write(&b, "dirty.txt", "WIP\n");

    let repo = Repo::open(&b).unwrap();
    let result = repo.execute_update(&UpdateOptions::default(), &CancelToken::default());

    assert!(
        result.is_err(),
        "整合被 hook 拒绝应返回错误,实际 {result:?}"
    );

    // 关键:脏改动不能被遗弃在 stash 里 —— autostash 应已还原。
    let stashes = repo.stashes().unwrap();
    assert!(
        stashes.is_empty(),
        "整合失败后不应残留 autostash,实际 {stashes:?}"
    );
    assert_eq!(
        std::fs::read_to_string(b.join("dirty.txt")).unwrap(),
        "WIP\n",
        "脏改动应被还原回工作区"
    );

    // 不应残留半完成的 merge。
    assert!(
        repo.status().unwrap().conflicted.is_empty(),
        "不应残留冲突/半完成整合"
    );

    cleanup(&[&a, &remote, &b]);
}

// ========== stage/commit/push 测试 ==========

#[test]
fn stage_and_commit_advances_head() {
    let dir = init_repo("sc");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();

    // 记录旧 HEAD
    let old_head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let old_head = String::from_utf8_lossy(&old_head.stdout).trim().to_string();

    write(&dir, "b.txt", "world");
    repo.stage(&[Path::new("b.txt")]).unwrap();

    let opts = gitcore::CommitOptions {
        message: "add b".into(),
        allow_empty: false,
        amend: false,
        no_verify: false,
    };
    let sha = repo.commit(&opts).unwrap();
    assert_eq!(sha.len(), 8, "SHA 应为 8 位");

    // 验证 HEAD 改变
    let new_head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let new_head = String::from_utf8_lossy(&new_head.stdout).trim().to_string();
    assert_ne!(old_head, new_head, "commit 应改变 HEAD");

    let st = repo.status().unwrap();
    assert!(!st.dirty, "commit 后应干净");
    assert_eq!(st.files.len(), 0);

    cleanup(&[&dir]);
}

#[test]
fn unstage_removes_from_index() {
    let dir = init_repo("us");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();
    write(&dir, "b.txt", "world");
    repo.stage(&[Path::new("b.txt")]).unwrap();

    let st = repo.status().unwrap();
    assert_eq!(st.files.len(), 1);
    assert!(matches!(st.files[0].state, gitcore::FileState::Staged));

    repo.unstage(&[Path::new("b.txt")]).unwrap();

    let st = repo.status().unwrap();
    assert_eq!(st.files.len(), 1);
    assert!(matches!(st.files[0].state, gitcore::FileState::Untracked));

    cleanup(&[&dir]);
}

// 回归:整个未跟踪目录,git 默认折叠成 "dir/" 单条目(尾斜杠),前端取 basename 得空名、
// 且目录无法 diff/单独暂存;status 必须用 -uall 把未跟踪目录展开到文件级。
#[test]
fn status_expands_untracked_directory_to_files() {
    let dir = init_repo("sx");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();
    std::fs::create_dir_all(dir.join("新目录")).unwrap();
    write(&dir, "新目录/x.txt", "x");
    write(&dir, "新目录/y.txt", "y");

    let paths: Vec<String> = repo
        .status()
        .unwrap()
        .files
        .iter()
        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
        .collect();

    assert!(
        paths.iter().all(|p| !p.ends_with('/')),
        "未跟踪目录应展开到文件级,不应出现尾斜杠条目: {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p == "新目录/x.txt") && paths.iter().any(|p| p == "新目录/y.txt"),
        "目录内文件应各自作为未跟踪条目出现: {paths:?}"
    );

    cleanup(&[&dir]);
}

#[test]
fn discard_reverts_to_head_with_stash_backup() {
    let dir = init_repo("dc");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();
    // 改一个已跟踪文件 + 加一个未跟踪文件
    write(&dir, "a.txt", "modified");
    write(&dir, "new.txt", "untracked");
    assert_eq!(repo.status().unwrap().files.len(), 2);

    repo.discard(&[Path::new("a.txt"), Path::new("new.txt")])
        .unwrap();

    // 工作区回到 HEAD:a.txt 恢复原内容,new.txt 被移除
    assert!(!repo.status().unwrap().dirty, "discard 后工作区应干净");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "hello");
    assert!(!dir.join("new.txt").exists(), "未跟踪文件应被移除");

    // 兜底:改动进了 stash,pop 能完整找回
    assert_eq!(repo.stashes().unwrap().len(), 1, "应有一条兜底 stash");
    repo.stash_pop("stash@{0}").unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "modified"
    );
    assert!(dir.join("new.txt").exists(), "pop 后未跟踪文件应找回");

    cleanup(&[&dir]);
}

#[test]
fn file_actions_use_literal_paths() {
    let dir = init_repo("literal-actions");
    let repo = Repo::open(&dir).unwrap();
    let file = Path::new("[id].ts");
    let option = Path::new("-a");
    for name in ["[id].ts", "i.ts", "-a"] {
        write(&dir, name, "base\n");
    }
    repo.stage(&[option]).unwrap();
    repo.unstage(&[option]).unwrap();
    assert!(repo.staged_diff().unwrap().is_empty());
    commit_all(&dir, "base");
    write(&dir, "i.ts", "other\n");
    commit_all(&dir, "other");
    let history = repo.file_history(file, &Default::default()).unwrap();
    assert_eq!(history.len(), 1);
    assert!(repo.commit_file_diff("HEAD", file).unwrap().is_none());

    write(&dir, "i.ts", "unrelated\n");
    assert!(repo.file_unstaged_diff(file).unwrap().is_none());
    assert!(repo.file_diff_vs_head(file).unwrap().is_none());
    write(&dir, "[id].ts", "chosen\n");
    repo.stage(&[file]).unwrap();
    assert_eq!(
        git_out(&dir, &["diff", "--cached", "--name-only"]),
        "[id].ts"
    );
    repo.stage(&[Path::new("i.ts")]).unwrap();
    repo.unstage(&[file]).unwrap();
    assert!(repo.file_staged_diff(file).unwrap().is_none());
    assert_eq!(git_out(&dir, &["diff", "--cached", "--name-only"]), "i.ts");
    repo.commit_paths("chosen", &["[id].ts".into()], false)
        .unwrap();
    assert_eq!(git_out(&dir, &["show", "HEAD:i.ts"]), "other");
    assert_eq!(git_out(&dir, &["show", ":i.ts"]), "unrelated");
    assert_eq!(git_out(&dir, &["show", "HEAD:[id].ts"]), "chosen");
    cleanup(&[&dir]);
}

#[test]
fn selective_stash_and_discard_use_literal_paths() {
    let dir = init_repo("literal-stash");
    let repo = Repo::open(&dir).unwrap();
    write(&dir, "[id].ts", "base");
    write(&dir, "i.ts", "base");
    commit_all(&dir, "base");
    write(&dir, "[id].ts", "chosen");
    write(&dir, "i.ts", "unrelated");
    repo.stash_push(None, Some(&["[id].ts".into()])).unwrap();
    assert_eq!(git_out(&dir, &["diff", "--name-only"]), "i.ts");
    repo.stash_pop("stash@{0}").unwrap();
    let undo = repo.discard(&[Path::new("[id].ts")]).unwrap().unwrap();
    assert_eq!(git_out(&dir, &["diff", "--name-only"]), "i.ts");
    repo.undo(&undo).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("[id].ts")).unwrap(),
        "chosen"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("i.ts")).unwrap(),
        "unrelated"
    );
    cleanup(&[&dir]);
}

#[test]
fn stage_hunk_stages_only_selected_change() {
    let dir = init_repo("sh");
    write(&dir, "f.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
    commit_all(&dir, "init");
    // 改首尾两行 → 中间有足够间隔,应解析成两个分离 hunk
    write(&dir, "f.txt", "1-mod\n2\n3\n4\n5\n6\n7\n8\n9\n10-mod\n");

    let repo = Repo::open(&dir).unwrap();
    let files = repo.unstaged_diff().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].hunks.len(), 2, "首尾两处改动应是 2 个 hunk");

    // 只暂存第一个 hunk
    repo.stage_hunk(&files[0], &files[0].hunks[0]).unwrap();

    let staged = repo.staged_diff().unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].hunks.len(), 1, "暂存区只含第一处改动");
    let unstaged = repo.unstaged_diff().unwrap();
    assert_eq!(unstaged[0].hunks.len(), 1, "还剩第二处改动未暂存");

    cleanup(&[&dir]);
}

#[test]
fn unstage_hunk_removes_from_index() {
    let dir = init_repo("uh");
    write(&dir, "f.txt", "1\n2\n3\n");
    commit_all(&dir, "init");
    write(&dir, "f.txt", "1-mod\n2\n3\n");

    let repo = Repo::open(&dir).unwrap();
    repo.stage(&[Path::new("f.txt")]).unwrap();
    assert_eq!(repo.staged_diff().unwrap()[0].hunks.len(), 1);

    // 取消暂存这个 hunk
    let staged = repo.staged_diff().unwrap();
    repo.unstage_hunk(&staged[0], &staged[0].hunks[0]).unwrap();

    assert!(repo.staged_diff().unwrap().is_empty(), "取消后暂存区应空");
    assert_eq!(
        repo.unstaged_diff().unwrap()[0].hunks.len(),
        1,
        "改动回到未暂存"
    );

    cleanup(&[&dir]);
}

#[test]
fn stage_lines_stages_only_selected_lines() {
    let dir = init_repo("sl");
    write(&dir, "f.txt", "a\n");
    commit_all(&dir, "init");
    // 同一个 hunk 内新增 b、c 两行
    write(&dir, "f.txt", "a\nb\nc\n");

    let repo = Repo::open(&dir).unwrap();
    let files = repo.unstaged_diff().unwrap();
    let hunk = &files[0].hunks[0];
    let added: Vec<usize> = hunk
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.kind, gitcore::LineKind::Added))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(added.len(), 2, "新增 b、c 两行");

    // 只暂存第一行新增(b)
    repo.stage_lines(&files[0], hunk, &[added[0]]).unwrap();

    let staged_added: Vec<String> = repo.staged_diff().unwrap()[0].hunks[0]
        .lines
        .iter()
        .filter(|l| matches!(l.kind, gitcore::LineKind::Added))
        .map(|l| l.content.clone())
        .collect();
    assert_eq!(staged_added, vec!["b"], "暂存区只含选中的 b");

    let unstaged_added: Vec<String> = repo.unstaged_diff().unwrap()[0].hunks[0]
        .lines
        .iter()
        .filter(|l| matches!(l.kind, gitcore::LineKind::Added))
        .map(|l| l.content.clone())
        .collect();
    assert_eq!(unstaged_added, vec!["c"], "工作区还剩未选的 c");

    cleanup(&[&dir]);
}

#[test]
fn unstage_lines_keeps_adjacent_changes_in_index() {
    let dir = init_repo("unstage-lines");
    write(&dir, "f", "a\nb\nc\nd\n");
    commit_all(&dir, "base");
    let repo = Repo::open(&dir).unwrap();
    write(&dir, "f", "a\nx\ny\nd\n");
    repo.stage_all().unwrap();
    let file = &repo.staged_diff().unwrap()[0];
    repo.unstage_lines(file, &file.hunks[0], &[1, 3]).unwrap();
    assert_eq!(git_out(&dir, &["show", ":f"]), "a\nb\ny\nd");
    assert_eq!(
        std::fs::read_to_string(dir.join("f")).unwrap(),
        "a\nx\ny\nd\n"
    );
    cleanup(&[&dir]);
}

#[test]
fn selected_lines_handle_created_and_deleted_files() {
    let dir = init_repo("partial-new-delete");
    write(&dir, "deleted file", "a\nb\nc\n");
    commit_all(&dir, "base");
    std::fs::remove_file(dir.join("deleted file")).unwrap();
    write(&dir, "new file", "a\nb\nc\n");
    let repo = Repo::open(&dir).unwrap();
    repo.stage(&[Path::new("new file")]).unwrap();
    let new = &repo.staged_diff().unwrap()[0];
    repo.unstage_lines(new, &new.hunks[0], &[1]).unwrap();
    assert_eq!(git_out(&dir, &["show", ":new file"]), "a\nc");
    let deleted = repo
        .file_unstaged_diff(Path::new("deleted file"))
        .unwrap()
        .unwrap();
    repo.stage_lines(&deleted, &deleted.hunks[0], &[1]).unwrap();
    assert_eq!(git_out(&dir, &["show", ":deleted file"]), "a\nc");
    cleanup(&[&dir]);
}

#[test]
fn selected_lines_preserve_missing_trailing_newline() {
    let dir = init_repo("partial-no-newline");
    write(&dir, "f", "a\nb\nc");
    commit_all(&dir, "base");
    write(&dir, "f", "A\nb\nC");
    let repo = Repo::open(&dir).unwrap();
    let file = &repo.unstaged_diff().unwrap()[0];
    repo.stage_lines(file, &file.hunks[0], &[3, 4]).unwrap();
    let index = || repo.cat_file_at_rev("", Path::new("f")).unwrap();
    assert_eq!(index(), "a\nb\nC");
    // 单独保留旧末行或只选新增行时，需要在两个版本之间补一个换行。
    repo.unstage_all().unwrap();
    repo.stage_lines(file, &file.hunks[0], &[4]).unwrap();
    assert_eq!(index(), "a\nb\nc\nC");
    repo.stage_all().unwrap();
    let staged = &repo.staged_diff().unwrap()[0];
    repo.unstage_lines(staged, &staged.hunks[0], &[3]).unwrap();
    assert_eq!(index(), "A\nb\nc\nC");
    cleanup(&[&dir]);
}

#[test]
fn unstaged_diff_includes_untracked_files() {
    let dir = init_repo("ut");
    write(&dir, "a.txt", "x\n");
    commit_all(&dir, "init");
    // 改已跟踪 + 新增未跟踪
    write(&dir, "a.txt", "x\ny\n");
    write(&dir, "new.txt", "hello\nworld\n");

    let repo = Repo::open(&dir).unwrap();
    let files = repo.unstaged_diff().unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"a.txt"), "含已跟踪改动");
    assert!(paths.contains(&"new.txt"), "含未跟踪文件");

    // new.txt 内容全部为新增行
    let nf = files.iter().find(|f| f.path == "new.txt").unwrap();
    let added: Vec<&str> = nf.hunks[0]
        .lines
        .iter()
        .filter(|l| matches!(l.kind, gitcore::LineKind::Added))
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(added, vec!["hello", "world"]);

    // 暂存未跟踪文件的 hunk → 进入暂存区(等同 git add)
    repo.stage_hunk(nf, &nf.hunks[0]).unwrap();
    assert!(
        repo.staged_diff()
            .unwrap()
            .iter()
            .any(|f| f.path == "new.txt"),
        "stage_hunk 后 new.txt 应已暂存"
    );

    cleanup(&[&dir]);
}

#[test]
fn unstaged_diff_excludes_ignored_files() {
    let dir = init_repo("ig");
    write(&dir, "a.txt", "x\n");
    write(&dir, ".gitignore", "ignored.txt\n");
    commit_all(&dir, "init");
    write(&dir, "ignored.txt", "secret\n"); // 被 .gitignore 忽略
    write(&dir, "visible.txt", "new\n"); // 正常未跟踪

    let repo = Repo::open(&dir).unwrap();
    let paths: Vec<String> = repo
        .unstaged_diff()
        .unwrap()
        .iter()
        .map(|f| f.path.clone())
        .collect();
    assert!(
        paths.iter().any(|p| p == "visible.txt"),
        "正常未跟踪文件应显示"
    );
    assert!(
        !paths.iter().any(|p| p == "ignored.txt"),
        "gitignore 忽略的文件不应显示"
    );

    cleanup(&[&dir]);
}

#[test]
fn commit_files_parses_changed_files() {
    let dir = init_repo("cf");
    write(&dir, "a.txt", "1\n");
    write(&dir, "b.txt", "2\n");
    commit_all(&dir, "two files");

    let repo = Repo::open(&dir).unwrap();
    let sha = repo.log(&gitcore::LogOptions::default()).unwrap()[0]
        .sha
        .clone();
    let files = repo.commit_files(&sha).unwrap();

    assert_eq!(files.len(), 2, "该 commit 改了两个文件");
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"a.txt"));
    assert!(paths.contains(&"b.txt"));

    cleanup(&[&dir]);
}

#[test]
fn log_graph_marks_commit_rows_and_merges() {
    let dir = init_repo("lg");
    write(&dir, "a.txt", "1");
    commit_all(&dir, "c1");
    write(&dir, "a.txt", "2");
    commit_all(&dir, "c2");
    // 造一个分支并 --no-ff 合并,产生拓扑图连接行
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    write(&dir, "b.txt", "x");
    commit_all(&dir, "feat1");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "c.txt", "y");
    commit_all(&dir, "main1");
    git(&dir, &["merge", "--no-ff", "feat", "-m", "merge feat"]);

    let repo = Repo::open(&dir).unwrap();
    let rows = repo.log_graph(&gitcore::LogOptions::default()).unwrap();

    // 5 个提交:c1 c2 feat1 main1 merge
    let commit_rows: Vec<_> = rows.iter().filter(|r| r.entry.is_some()).collect();
    assert_eq!(commit_rows.len(), 5, "应有 5 个 commit 行");
    // full_sha 为完整 40 位,短 sha 是其前缀(供复制哈希用)
    let e = commit_rows[0].entry.as_ref().unwrap();
    assert_eq!(e.full_sha.len(), 40, "full_sha 应为 40 位");
    assert!(e.full_sha.starts_with(&e.sha), "短 sha 应是 full_sha 前缀");
    // 合并历史应产生至少一行纯连接行(无 commit)
    assert!(rows.iter().any(|r| r.entry.is_none()), "应有图形连接行");
    // commit 行带图形标记
    assert!(commit_rows[0].graph.contains('*'), "commit 行图形含 *");

    cleanup(&[&dir]);
}

#[test]
fn log_topology_skip_window_appends_seamlessly() {
    // 滚动加载的正确性根基:lane/edges 依赖完整前缀序列,分页取回的增量窗口
    // 必须与一次性全量取的对应切片逐条一致(sha/lane/edges),否则前端拼接后图形错位。
    let dir = init_repo("tsw");
    write(&dir, "a.txt", "1");
    commit_all(&dir, "c1");
    write(&dir, "a.txt", "2");
    commit_all(&dir, "c2");
    // 分支 + --no-ff 合并:让窗口切分点跨越非平凡 lane 结构
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    write(&dir, "b.txt", "x");
    commit_all(&dir, "feat1");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "c.txt", "y");
    commit_all(&dir, "main1");
    git(&dir, &["merge", "--no-ff", "feat", "-m", "merge feat"]);

    let repo = Repo::open(&dir).unwrap();
    let full = repo
        .log_topology(&gitcore::LogOptions {
            max_count: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(full.anchor.is_none(), "首页无锚点");
    assert_eq!(full.commits.len(), 5);

    let first = repo
        .log_topology(&gitcore::LogOptions {
            max_count: 2,
            ..Default::default()
        })
        .unwrap();
    let more = repo
        .log_topology(&gitcore::LogOptions {
            max_count: 10,
            skip: 2,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        more.anchor.as_deref(),
        Some(first.commits[1].entry.full_sha.as_str()),
        "anchor 应为前一页最后一条的 full_sha"
    );
    assert_eq!(more.commits.len(), 3, "增量窗口应为剩余 3 条");

    let stitched: Vec<_> = first.commits.iter().chain(more.commits.iter()).collect();
    for (s, f) in stitched.iter().zip(full.commits.iter()) {
        assert_eq!(s.entry.full_sha, f.entry.full_sha, "拼接序列与全量一致");
        assert_eq!(s.lane, f.lane, "{} 的 lane 应与全量一致", f.entry.sha);
        assert_eq!(s.edges, f.edges, "{} 的 edges 应与全量一致", f.entry.sha);
    }

    cleanup(&[&dir]);
}

#[test]
fn commit_empty_staging_fails() {
    let dir = init_repo("ce");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();
    let opts = gitcore::CommitOptions {
        message: "empty".into(),
        allow_empty: false,
        amend: false,
        no_verify: false,
    };

    let err = repo.commit(&opts).unwrap_err();
    assert!(
        matches!(err, gitcore::Error::Precondition(_)),
        "空暂存区应拒绝 commit"
    );

    cleanup(&[&dir]);
}

#[test]
fn push_to_bare_remote() {
    let remote = bare_remote("pbr");
    let dir = clone(&remote, "pbr-local");

    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");
    git(&dir, &["push"]);

    write(&dir, "b.txt", "world");
    commit_all(&dir, "second");

    let repo = Repo::open(&dir).unwrap();
    let outcome = repo.push().unwrap();
    assert_eq!(outcome, gitcore::PushOutcome::Success);

    // 验证 remote 收到了
    let remote_log = Command::new("git")
        .args(["log", "--oneline"])
        .current_dir(&remote)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&remote_log.stdout);
    assert!(log.contains("second"), "remote 应收到 second 提交");

    cleanup(&[&remote, &dir]);
}

#[test]
fn push_without_upstream_returns_no_upstream() {
    let dir = init_repo("pnu");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();
    let outcome = repo.push().unwrap();
    assert_eq!(outcome, gitcore::PushOutcome::NoUpstream);

    cleanup(&[&dir]);
}

#[test]
fn update_restores_partial_staging_and_honors_cancellation_after_fetch() {
    let (a, remote, b) = setup_divergent_no_conflict("partial-update");
    let repo = Repo::open(&b).unwrap();
    let head = git_out(&b, &["rev-parse", "HEAD"]);
    write(&b, "f.txt", "staged");
    git(&b, &["add", "f.txt"]);
    write(&b, "f.txt", "working");
    let check_local = || {
        assert_eq!(git_out(&b, &["show", ":f.txt"]), "staged");
        assert_eq!(std::fs::read_to_string(b.join("f.txt")).unwrap(), "working");
        assert!(repo.stashes().unwrap().is_empty());
    };
    let opts = UpdateOptions::default();
    for phase in ["正在分析提交", "正在暂存工作区改动", "正在整合"] {
        let cancel = CancelToken::default();
        let result = repo.execute_update_streaming(
            &opts,
            &mut |progress| {
                if progress.phase == phase {
                    cancel.cancel();
                }
            },
            &cancel,
        );
        assert!(
            matches!(result, Err(gitcore::Error::Cancelled)),
            "{phase}: {result:?}"
        );
        assert_eq!(git_out(&b, &["rev-parse", "HEAD"]), head);
        check_local();
    }
    repo.execute_update(&opts, &CancelToken::default()).unwrap();
    assert_ne!(git_out(&b, &["rev-parse", "HEAD"]), head);
    check_local();
    cleanup(&[&a, &remote, &b]);
}

#[test]
fn push_non_fast_forward_rejected() {
    let remote = bare_remote("pnff");
    let a = clone(&remote, "pnff-a");

    // 初始提交(让 remote 有内容)
    write(&a, "init.txt", "init");
    commit_all(&a, "init");
    git(&a, &["push", "-u", "origin", "main"]);

    let b = clone(&remote, "pnff-b");

    // a 再提交并推送
    write(&a, "a.txt", "from-a");
    commit_all(&a, "a-change");
    git(&a, &["push"]);

    // b 本地提交(不知道 a 的改动)
    write(&b, "b.txt", "from-b");
    commit_all(&b, "b-change");

    let repo = Repo::open(&b).unwrap();
    let outcome = repo.push().unwrap();
    assert_eq!(
        outcome,
        gitcore::PushOutcome::NonFastForward,
        "远端领先时 push 应被拒"
    );
    let cancel = CancelToken::default();
    assert_eq!(
        repo.push_streaming(true, &mut |_| {}, &cancel).unwrap(),
        gitcore::PushOutcome::NonFastForward
    );
    // 远端名称中的 rejected 不能触发自动整合。
    git(
        &b,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "./rejected-offline.git",
        ],
    );
    for result in [
        repo.push(),
        repo.push_streaming(false, &mut |_| {}, &cancel),
    ] {
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("rejected-offline.git"));
    }

    cleanup(&[&remote, &a, &b]);
}

// ========== fetch streaming(进度 / 取消)测试 ==========

#[test]
fn fetch_streaming_updates_remote_tracking() {
    use gitcore::{CancelToken, Progress};
    // a 推到裸库;b 克隆后 a 再推一提交 → fetch 后 b 应落后 1。
    let a = init_repo("fs-a");
    write(&a, "f.txt", "1");
    commit_all(&a, "c1");
    let remote = bare_remote("fs-remote");
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);

    let b = clone(&remote, "fs-b");

    write(&a, "f.txt", "2");
    commit_all(&a, "c2");
    git(&a, &["push", "-q", "origin", "main"]);

    let repo = Repo::open(&b).unwrap();
    let cancel = CancelToken::default();
    let mut cb = |_p: Progress| {};
    repo.fetch_streaming(&mut cb, &cancel).unwrap();

    // fetch 已更新 origin/main 到 c2,故应检测到落后 1。
    assert_eq!(repo.status().unwrap().behind, 1, "fetch 后应落后 1");

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn fetch_streaming_honors_precancelled_token() {
    use gitcore::{CancelToken, Error, Progress};
    let remote = bare_remote("fsc-remote");
    let b = clone(&remote, "fsc-b");

    let repo = Repo::open(&b).unwrap();
    let cancel = CancelToken::default();
    cancel.cancel(); // 进 fetch 前就取消:读循环第一轮即中止,与 fetch 快慢无关。
    let mut cb = |_p: Progress| {};
    let r = repo.fetch_streaming(&mut cb, &cancel);
    assert!(
        matches!(r, Err(Error::Cancelled)),
        "预置取消应返回 Cancelled,实际 {r:?}"
    );

    cleanup(&[&remote, &b]);
}

#[test]
fn push_streaming_succeeds_to_bare_remote() {
    use gitcore::{CancelToken, Progress};
    let remote = bare_remote("pss-remote");
    let dir = clone(&remote, "pss-local");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");
    git(&dir, &["push", "-q", "-u", "origin", "main"]); // 建立 upstream

    write(&dir, "b.txt", "world");
    commit_all(&dir, "second");

    let repo = Repo::open(&dir).unwrap();
    let cancel = CancelToken::default();
    let mut cb = |_p: Progress| {};
    assert_eq!(
        repo.push_streaming(false, &mut cb, &cancel).unwrap(),
        gitcore::PushOutcome::Success
    );

    // 验证 remote 真收到了 second。
    let log = Command::new("git")
        .args(["log", "--oneline"])
        .current_dir(&remote)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&log.stdout).contains("second"),
        "remote 应收到 second 提交"
    );

    cleanup(&[&remote, &dir]);
}

// 预置取消应在 fetch 阶段(autostash 之前)就中止 update,不产生任何 stash。
#[test]
fn update_honors_precancelled_token_before_autostash() {
    let (a, remote, b) = setup_divergent_no_conflict("ucancel");
    // 弄脏工作区:若取消晚到(autostash 之后才生效),会残留 stash —— 用它反证取消够早。
    write(&b, "dirty.txt", "WIP\n");

    let repo = Repo::open(&b).unwrap();
    let cancel = CancelToken::default();
    cancel.cancel(); // 进 fetch 前取消:fetch 读循环第一轮即中止,早于 autostash。
    let r = repo.execute_update(&UpdateOptions::default(), &cancel);
    assert!(
        matches!(r, Err(gitcore::Error::Cancelled)),
        "预置取消应返回 Cancelled,实际 {r:?}"
    );

    // 取消发生在 autostash 之前:不应残留 stash,脏改动仍在工作区。
    assert!(repo.stashes().unwrap().is_empty(), "取消不应残留 autostash");
    assert_eq!(
        std::fs::read_to_string(b.join("dirty.txt")).unwrap(),
        "WIP\n"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn commit_amend_rewrites_head_without_new_commit() {
    let dir = init_repo("amend");
    write(&dir, "a.txt", "hello");
    commit_all(&dir, "init");

    let repo = Repo::open(&dir).unwrap();

    // 正常提交 b.txt
    write(&dir, "b.txt", "world");
    repo.stage(&[Path::new("b.txt")]).unwrap();
    repo.commit(&gitcore::CommitOptions {
        message: "add b".into(),
        allow_empty: false,
        amend: false,
        no_verify: false,
    })
    .unwrap();

    let rev_count = |d: &Path| -> usize {
        let out = Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(d)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    };
    let before = rev_count(&dir);

    // amend:无新暂存改动,仅改 message —— 验证 amend 跳过"暂存区为空"检查
    repo.commit(&gitcore::CommitOptions {
        message: "add b (reworded)".into(),
        allow_empty: false,
        amend: true,
        no_verify: false,
    })
    .unwrap();

    // 提交数不变(替换而非新增)
    assert_eq!(rev_count(&dir), before, "amend 不应增加提交数");

    // 顶部 message 已改写
    let msg = Command::new("git")
        .args(["log", "-1", "--format=%s"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&msg.stdout).trim(),
        "add b (reworded)",
        "amend 应改写顶部提交 message"
    );

    cleanup(&[&dir]);
}

#[test]
fn blame_attributes_lines_to_commits() {
    let dir = init_repo("blame");
    write(&dir, "f.txt", "line1\nline2\n");
    commit_all(&dir, "first");
    // 只改第二行,使两行归属不同提交
    write(&dir, "f.txt", "line1\nline2-changed\n");
    commit_all(&dir, "second");

    let repo = Repo::open(&dir).unwrap();
    let blame = repo.blame(Path::new("f.txt")).unwrap();

    assert_eq!(blame.len(), 2, "应有 2 行 blame");
    assert_eq!(blame[0].line_no, 1);
    assert_eq!(blame[0].content, "line1");
    assert_eq!(blame[1].line_no, 2);
    assert_eq!(blame[1].content, "line2-changed");
    assert_ne!(blame[0].full_sha, blame[1].full_sha, "两行应来自不同提交");
    assert!(!blame[0].author.is_empty(), "应解析出作者");
    assert!(blame[0].time > 0, "应解析出时间戳");

    cleanup(&[&dir]);
}

// ── smart checkout(脏工作区智能切换)──

fn head_branch(dir: &PathBuf) -> String {
    Repo::open(dir).unwrap().status().unwrap().branch.unwrap()
}

#[test]
fn stale_checkout_targets_cannot_restore_worktree_files() {
    let dir = init_repo("stale-checkout");
    write(&dir, "gone", "base");
    commit_all(&dir, "base");
    let repo = Repo::open(&dir).unwrap();
    write(&dir, "gone", "staged");
    repo.stage_all().unwrap();
    write(&dir, "gone", "work in progress");
    assert!(repo.switch_branch("gone").is_err());
    assert!(repo.switch_branch_autostash("gone").is_err());
    assert!(repo.checkout_commit("gone").is_err());
    assert_eq!(
        std::fs::read_to_string(dir.join("gone")).unwrap(),
        "work in progress"
    );
    assert_eq!(git_out(&dir, &["show", ":gone"]), "staged");
    assert_eq!(head_branch(&dir), "main");
    cleanup(&[&dir]);
}

#[test]
fn create_and_switch_is_atomic_when_blocked() {
    let dir = init_repo("switch-atomic");
    let repo = Repo::open(&dir).unwrap();
    repo.create_and_switch_branch("work", None).unwrap();
    assert_eq!(head_branch(&dir), "work");
    write(&dir, "f", "old");
    commit_all(&dir, "old");
    git(&dir, &["branch", "start"]);
    write(&dir, "f", "new");
    commit_all(&dir, "new");
    git(&dir, &["tag", "start"]);
    write(&dir, "f", "dirty");
    let create = || repo.create_and_switch_branch("topic", Some("refs/heads/start"));
    assert!(create().is_err());
    assert_eq!(head_branch(&dir), "work");
    assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "dirty");
    assert!(!repo.branches().unwrap().iter().any(|b| b.name == "topic"));
    write(&dir, "f", "new");
    create().unwrap();
    assert_eq!(head_branch(&dir), "topic");
    assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "old");
    cleanup(&[&dir]);
}

#[test]
fn branch_and_tag_lists_preserve_ambiguous_names_and_tracking_counts() {
    let dir = init_repo("ambiguous-refs");
    write(&dir, "release", "old");
    commit_all(&dir, "base");
    git(&dir, &["tag", "release"]);
    git(&dir, &["tag", "origin/topic"]);
    git(&dir, &["branch", "--track", "release", "main"]);
    write(&dir, "release", "new");
    commit_all(&dir, "next");
    git(&dir, &["remote", "add", "origin", "."]);
    git(&dir, &["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    git(&dir, &["branch", "origin/topic"]);
    let repo = Repo::open(&dir).unwrap();
    let branches = repo.branches().unwrap();
    assert_eq!(
        branches
            .iter()
            .find(|b| b.name == "release")
            .unwrap()
            .behind,
        1
    );
    assert!(repo.tags().unwrap().iter().any(|t| t.name == "release"));
    assert_eq!(repo.remote_branches().unwrap()[0].name, "origin/topic");
    repo.checkout_remote("origin/topic").unwrap();
    assert_eq!(head_branch(&dir), "topic");
    assert_eq!(git_out(&dir, &["log", "-1", "--format=%s"]), "next");
    repo.delete_tag("release").unwrap();
    assert!(repo.branches().unwrap().iter().any(|b| b.name == "release"));
    cleanup(&[&dir]);
}

#[test]
fn branch_and_tag_names_are_not_options() {
    let dir = init_repo("ref-names");
    write(&dir, "f", "base");
    commit_all(&dir, "base");
    let repo = Repo::open(&dir).unwrap();
    assert!(repo.create_branch("--list", None).is_err());
    assert!(repo.create_tag("--list", None, None).is_err());
    assert!(repo.tags().unwrap().is_empty());
    assert_eq!(repo.branches().unwrap().len(), 1);
    cleanup(&[&dir]);
}

#[test]
fn smart_switch_clean_worktree_switches() {
    let dir = init_repo("sc-clean");
    write(&dir, "a.txt", "base");
    commit_all(&dir, "init");
    git(&dir, &["branch", "feat"]);

    let r = Repo::open(&dir).unwrap().switch_branch_autostash("feat");
    assert!(matches!(r, Ok(SwitchOutcome::Switched)), "干净应直接切换");
    assert_eq!(head_branch(&dir), "feat");

    cleanup(&[&dir]);
}

#[test]
fn switch_branch_ignores_dirty_submodule_pointer() {
    // 子模块工作树指向与主仓记录的 gitlink 不一致时,主仓切换分支不应被预检
    // 拦下报"工作区有未提交改动"——git 本身允许此切换(回归:--ignore-submodules=all)。
    let main = init_repo("subptr-main");
    write(&main, "a.txt", "base");
    commit_all(&main, "init");

    // 独立子仓,两个提交(供回退制造指针不匹配)。
    let sub = init_repo("subptr-sub");
    git(&sub, &["commit", "--allow-empty", "-qm", "s1"]);
    git(&sub, &["commit", "--allow-empty", "-qm", "s2"]);

    // 主仓加子模块(file 协议需放行)并提交,再建一个目标分支。
    let sub_url = sub.to_string_lossy().to_string();
    git(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &sub_url,
            "sub",
        ],
    );
    commit_all(&main, "add submodule");
    git(&main, &["branch", "feat"]);

    // 子模块工作树退回上一个提交 → 主仓 `git status` 显示 " M sub"(指针不匹配)。
    let subdir = main.join("sub");
    git(&subdir, &["checkout", "-q", "HEAD~1"]);

    // 预检忽略子模块,切换应成功。
    let r = Repo::open(&main).unwrap().switch_branch("feat");
    assert!(r.is_ok(), "子模块指针差异不应阻止主仓切换分支: {r:?}");
    assert_eq!(head_branch(&main), "feat");

    cleanup(&[&main, &sub]);
}

#[test]
fn smart_switch_dirty_nonconflicting_carries_change() {
    // a.txt 两分支相同、b.txt 不同;脏改动落在 a.txt → 贴回不冲突。
    let dir = init_repo("sc-carry");
    write(&dir, "a.txt", "base");
    write(&dir, "b.txt", "b-main");
    commit_all(&dir, "init");
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    write(&dir, "b.txt", "b-feat");
    commit_all(&dir, "feat changes b");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "a.txt", "dirty-a"); // 脏:改 a.txt(两分支一致,贴回安全)

    let r = Repo::open(&dir).unwrap().switch_branch_autostash("feat");
    assert!(
        matches!(r, Ok(SwitchOutcome::Switched)),
        "无冲突应 Switched,实际 {r:?}"
    );
    assert_eq!(head_branch(&dir), "feat");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "dirty-a",
        "脏改动应贴回新分支"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "b-feat",
        "新分支自身的内容应生效"
    );

    cleanup(&[&dir]);
}

#[test]
fn smart_switch_dirty_conflicting_reports_stash_conflict() {
    // a.txt 在 feat 与脏改动各不相同 → 贴回冲突。
    let dir = init_repo("sc-conflict");
    write(&dir, "a.txt", "base");
    commit_all(&dir, "init");
    git(&dir, &["checkout", "-q", "-b", "feat"]);
    write(&dir, "a.txt", "feat-version");
    commit_all(&dir, "feat changes a");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "a.txt", "my-dirty"); // 脏:与 feat 的 a.txt 冲突

    let r = Repo::open(&dir).unwrap().switch_branch_autostash("feat");
    match r {
        Ok(SwitchOutcome::StashConflict { files }) => {
            assert!(
                files.iter().any(|f| f.ends_with("a.txt")),
                "冲突文件应含 a.txt,实际 {files:?}"
            );
        }
        other => panic!("贴回应冲突,实际 {other:?}"),
    }
    assert_eq!(head_branch(&dir), "feat", "已切到 feat(checkout 成功)");
    let content = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(content.contains("<<<<<<<"), "a.txt 应留有冲突标记");
    // stash 仍保留(贴回失败不丢改动)
    let stash_list = Repo::open(&dir).unwrap().stashes().unwrap();
    assert!(!stash_list.is_empty(), "贴回冲突时 stash 应保留");

    cleanup(&[&dir]);
}

#[test]
fn stash_actions_reject_shifted_entries() {
    let dir = init_repo("stash-shift");
    write(&dir, "f", "base");
    commit_all(&dir, "init");
    let repo = Repo::open(&dir).unwrap();
    write(&dir, "f", "first");
    repo.stash_push(Some("wip"), None).unwrap();
    let entry = &repo.stashes().unwrap()[0];
    write(&dir, "f", "second");
    repo.stash_push(Some("wip"), None).unwrap();
    let oid = Some(entry.oid.as_str());
    assert!(repo.stash_apply_checked(&entry.reff, oid).is_err());
    assert!(repo.stash_pop_checked(&entry.reff, oid).is_err());
    assert!(repo.stash_drop_checked(&entry.reff, oid).is_err());
    assert!(!repo.status().unwrap().dirty);
    assert_eq!(repo.stashes().unwrap().len(), 2);
    repo.stash_pop_checked("stash@{1}", oid).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "first");
    assert_eq!(repo.stashes().unwrap().len(), 1);
    cleanup(&[&dir]);
}

#[test]
fn stash_push_list_apply_drop_roundtrip() {
    let dir = init_repo("stash-rt");
    write(&dir, "a.txt", "base");
    commit_all(&dir, "init");
    write(&dir, "a.txt", "changed"); // 脏

    let repo = Repo::open(&dir).unwrap();
    repo.stash_push(Some("my wip"), None).unwrap();
    assert!(!repo.status().unwrap().dirty, "stash 后工作区应干净");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "base",
        "stash 后内容回到已提交版本"
    );

    let list = repo.stashes().unwrap();
    assert_eq!(list.len(), 1, "应有 1 条 stash");
    assert!(
        list[0].message.contains("my wip"),
        "应含自定义说明,实际 {:?}",
        list[0].message
    );

    // apply 保留 stash
    repo.stash_apply(&list[0].reff).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "changed",
        "apply 后改动回到工作区"
    );
    assert_eq!(repo.stashes().unwrap().len(), 1, "apply 保留 stash");

    // drop 删除
    repo.stash_drop(&list[0].reff).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 0, "drop 后无 stash");

    cleanup(&[&dir]);
}

#[test]
fn reset_mixed_keeps_worktree_hard_discards() {
    use gitcore::ResetMode;
    let dir = init_repo("reset");
    write(&dir, "a.txt", "v1\n");
    commit_all(&dir, "c1");
    let c1 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&dir)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    write(&dir, "a.txt", "v2\n");
    commit_all(&dir, "c2");

    let repo = Repo::open(&dir).unwrap();
    // mixed:HEAD 回到 c1,工作区文件仍是 c2 内容(v2)→ 相对 c1 为脏
    repo.reset(&c1, ResetMode::Mixed).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "v2\n",
        "mixed 不动工作区"
    );
    assert!(repo.status().unwrap().dirty, "mixed 后工作区应为脏");

    // hard:回到 c1 并丢弃工作区改动 → 文件变回 v1,干净
    repo.reset(&c1, ResetMode::Hard).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "v1\n",
        "hard 丢弃改动回到 c1"
    );
    assert!(!repo.status().unwrap().dirty, "hard 后工作区干净");

    cleanup(&[&dir]);
}

#[test]
fn tag_delete_rejects_replaced_annotation_on_same_commit() {
    let dir = init_repo("tag-replaced");
    write(&dir, "f", "base");
    commit_all(&dir, "base");
    let repo = Repo::open(&dir).unwrap();
    repo.create_tag("release", None, Some("old")).unwrap();
    let old = &repo.tags().unwrap()[0];
    git(&dir, &["tag", "-f", "-a", "-m", "new", "release"]);
    assert!(repo.delete_tag_checked(&old.name, &old.oid).is_err());
    let current = &repo.tags().unwrap()[0];
    assert_eq!(current.target, old.target);
    assert_eq!(current.message, "new");
    repo.delete_tag_checked(&current.name, &current.oid)
        .unwrap();
    assert!(repo.tags().unwrap().is_empty());
    cleanup(&[&dir]);
}

#[test]
fn tag_create_list_delete_roundtrip() {
    let dir = init_repo("tag");
    write(&dir, "a.txt", "v1\n");
    commit_all(&dir, "c1");

    let repo = Repo::open(&dir).unwrap();
    // 轻量标签(在 HEAD)
    repo.create_tag("v1.0", None, None).unwrap();
    // 注释标签(指定提交 = HEAD)
    let head = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&dir)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    repo.create_tag("v1.0-ann", Some(&head), Some("release one"))
        .unwrap();

    let tags = repo.tags().unwrap();
    assert_eq!(tags.len(), 2, "应有 2 个 tag");
    let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"v1.0"), "含轻量标签");
    assert!(names.contains(&"v1.0-ann"), "含注释标签");
    let ann = tags.iter().find(|t| t.name == "v1.0-ann").unwrap();
    assert_eq!(ann.message, "release one", "注释标签 message 为注释主题");

    repo.delete_tag("v1.0").unwrap();
    assert_eq!(repo.tags().unwrap().len(), 1, "删除后剩 1 个");

    cleanup(&[&dir]);
}

// ── 交互式变基(Interactively Rebase from Here) ──

fn head_sha(dir: &PathBuf) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn head_subject(dir: &Path) -> String {
    let out = Command::new("git")
        .args(["log", "-1", "--format=%s"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn rev_count(dir: &Path) -> usize {
    let out = Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn rebase_plan_lists_from_commit_to_head_oldest_first() {
    let dir = init_repo("rb-plan");
    write(&dir, "a.txt", "a\n");
    commit_all(&dir, "A");
    write(&dir, "b.txt", "b\n");
    commit_all(&dir, "B");
    let b = head_sha(&dir);
    write(&dir, "c.txt", "c\n");
    commit_all(&dir, "C");
    write(&dir, "d.txt", "d\n");
    commit_all(&dir, "D");

    let repo = Repo::open(&dir).unwrap();
    let plan = repo.rebase_plan(&b).unwrap();
    let msgs: Vec<&str> = plan.iter().map(|e| e.message.as_str()).collect();
    assert_eq!(
        msgs,
        ["B", "C", "D"],
        "应含 from_sha 起到 HEAD,oldest-first"
    );

    cleanup(&[&dir]);
}

#[test]
fn rebase_interactive_reword_squash_drop() {
    let dir = init_repo("rb-int");
    write(&dir, "a.txt", "a\n");
    commit_all(&dir, "A");
    write(&dir, "b.txt", "b\n");
    commit_all(&dir, "B");
    let b = head_sha(&dir);
    write(&dir, "c.txt", "c\n");
    commit_all(&dir, "C");
    write(&dir, "d.txt", "d\n");
    commit_all(&dir, "D");

    let repo = Repo::open(&dir).unwrap();
    let plan = repo.rebase_plan(&b).unwrap(); // [B, C, D]
    let items = vec![
        RebaseItem {
            sha: plan[0].full_sha.clone(),
            action: RebaseAction::Reword("B2".into()),
        },
        RebaseItem {
            sha: plan[1].full_sha.clone(),
            action: RebaseAction::Squash("BC".into()),
        },
        RebaseItem {
            sha: plan[2].full_sha.clone(),
            action: RebaseAction::Drop,
        },
    ];
    let outcome = repo.rebase_interactive(&b, &items).unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Resolved),
        "无冲突应 Resolved,实际 {outcome:?}"
    );

    // A + (B 折叠 C) = 2 个提交;D 丢弃。
    assert_eq!(rev_count(&dir), 2, "drop D、squash 折叠 C 后应剩 A + BC");
    assert_eq!(
        head_subject(&dir),
        "BC",
        "squash 的信息成为合并后提交 subject"
    );
    assert!(dir.join("b.txt").exists(), "B 保留");
    assert!(dir.join("c.txt").exists(), "C 的改动被折叠保留");
    assert!(!dir.join("d.txt").exists(), "D 被丢弃");

    cleanup(&[&dir]);
}

#[test]
fn rebase_interactive_requires_clean_worktree() {
    let dir = init_repo("rb-dirty");
    write(&dir, "a.txt", "a\n");
    commit_all(&dir, "A");
    let a = head_sha(&dir);
    write(&dir, "b.txt", "b\n");
    commit_all(&dir, "B");
    // 制造脏工作区
    write(&dir, "a.txt", "a-changed\n");

    let repo = Repo::open(&dir).unwrap();
    let items = vec![RebaseItem {
        sha: a.clone(),
        action: RebaseAction::Reword("A2".into()),
    }];
    assert!(
        repo.rebase_interactive(&a, &items).is_err(),
        "脏工作区应被拒绝"
    );

    cleanup(&[&dir]);
}

#[test]
fn rebase_interactive_sequential_conflicts_resolve_through() {
    // 三个提交都改 f.txt 同一行;把 [B, C] 重排为 [C, B] → 顺序两次冲突,
    // 直击 continue_update 新增的"下一个提交又冲突"分支(交互式变基最危险路径)。
    let dir = init_repo("rb-seq");
    write(&dir, "f.txt", "A\n");
    commit_all(&dir, "A");
    write(&dir, "f.txt", "B\n");
    commit_all(&dir, "B");
    let b = head_sha(&dir);
    write(&dir, "f.txt", "C\n");
    commit_all(&dir, "C");

    let repo = Repo::open(&dir).unwrap();
    let plan = repo.rebase_plan(&b).unwrap(); // [B, C]
    let items = vec![
        RebaseItem {
            sha: plan[1].full_sha.clone(),
            action: RebaseAction::Pick,
        }, // C 先
        RebaseItem {
            sha: plan[0].full_sha.clone(),
            action: RebaseAction::Pick,
        }, // 再 B
    ];

    // 冲突 #1:C 应用到 A 上冲突。
    let o1 = repo.rebase_interactive(&b, &items).unwrap();
    assert!(
        matches!(o1, UpdateOutcome::Conflicted { .. }),
        "重排后首个提交应冲突,实际 {o1:?}"
    );
    write(&dir, "f.txt", "C\n");
    git(&dir, &["add", "f.txt"]);

    // 冲突 #2:continue 推进到 B,又冲突(验证 continue_update 顺序冲突分支)。
    let o2 = repo.continue_update(None, false).unwrap();
    assert!(
        matches!(o2, UpdateOutcome::Conflicted { .. }),
        "续跑到第二个提交应再次冲突,实际 {o2:?}"
    );
    write(&dir, "f.txt", "B\n");
    git(&dir, &["add", "f.txt"]);

    // 二次解决后完成。
    let o3 = repo.continue_update(None, false).unwrap();
    assert!(
        matches!(o3, UpdateOutcome::Resolved),
        "二次解决后应完成,实际 {o3:?}"
    );
    assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "B\n");

    cleanup(&[&dir]);
}

// ── reflog 查看 ──

#[test]
fn reflog_lists_head_movements_newest_first() {
    let dir = init_repo("reflog");
    write(&dir, "f.txt", "A\n");
    commit_all(&dir, "A");
    write(&dir, "f.txt", "B\n");
    commit_all(&dir, "B");
    let b = head_sha(&dir);

    let repo = Repo::open(&dir).unwrap();
    let entries = repo.reflog(50).unwrap();
    assert!(entries.len() >= 2, "至少 A、B 两次提交的 reflog");
    assert_eq!(entries[0].selector, "HEAD@{0}", "最新在前");
    assert_eq!(entries[0].full_sha, b, "顶部指向最新提交 B");
    assert!(
        entries[0].action.contains("commit"),
        "最近动作应是 commit,实际 {:?}",
        entries[0].action
    );

    cleanup(&[&dir]);
}

// ── 推送 tag 到远程 ──

#[test]
fn push_tag_publishes_to_remote() {
    let work = init_repo("pushtag");
    write(&work, "f.txt", "1\n");
    commit_all(&work, "c1");
    let remote = bare_remote("pushtag-remote");
    git(
        &work,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&work, &["push", "-q", "-u", "origin", "main"]);

    let repo = Repo::open(&work).unwrap();
    repo.create_tag("v1.0", None, None).unwrap();
    repo.push_tag("v1.0").unwrap();

    // 远程裸库应已收到该 tag。
    let out = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(&remote)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("v1.0"),
        "push_tag 后远程应有 v1.0"
    );

    cleanup(&[&work, &remote]);
}

// ── 检出某提交(detached HEAD) ──

#[test]
fn checkout_commit_detaches_head() {
    let dir = init_repo("checkout-commit");
    write(&dir, "f.txt", "A\n");
    commit_all(&dir, "A");
    let a = head_sha(&dir);
    write(&dir, "f.txt", "B\n");
    commit_all(&dir, "B");

    let repo = Repo::open(&dir).unwrap();
    repo.checkout_commit(&a).unwrap();

    let st = repo.status().unwrap();
    assert!(
        st.branch.is_none(),
        "检出提交后应为 detached HEAD(branch=None)"
    );
    assert_eq!(head_sha(&dir), a, "HEAD 应指向被检出的提交 A");

    cleanup(&[&dir]);
}

#[test]
fn smart_checkout_commit_dirty_nonconflicting_carries_change() {
    // f.txt 两提交相同、g.txt 不同;脏改动落在 f.txt → 检出旧提交贴回不冲突。
    let dir = init_repo("scc-carry");
    write(&dir, "f.txt", "A\n");
    write(&dir, "g.txt", "G1\n");
    commit_all(&dir, "c1");
    let c1 = head_sha(&dir);
    write(&dir, "g.txt", "G2\n"); // c2 仅改 g.txt
    commit_all(&dir, "c2");
    write(&dir, "f.txt", "A-dirty\n"); // 脏:改 f.txt(两提交一致,贴回安全)

    let repo = Repo::open(&dir).unwrap();
    let r = repo.checkout_commit_autostash(&c1).unwrap();
    assert!(
        matches!(r, SwitchOutcome::Switched),
        "无冲突应 Switched,实际 {r:?}"
    );

    // 已进入 detached HEAD,停在 c1。
    assert!(
        repo.status().unwrap().branch.is_none(),
        "应为 detached HEAD"
    );
    assert_eq!(head_sha(&dir), c1, "HEAD 应指向 c1");
    assert_eq!(
        std::fs::read_to_string(dir.join("f.txt")).unwrap(),
        "A-dirty\n",
        "脏改动应贴回"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("g.txt")).unwrap(),
        "G1\n",
        "g.txt 应为 c1 版本"
    );

    cleanup(&[&dir]);
}

#[test]
fn smart_checkout_commit_dirty_conflicting_reports_stash_conflict() {
    // 第2行在目标提交与脏改动各不相同 → 贴回三方冲突。
    let dir = init_repo("scc-conflict");
    write(&dir, "f.txt", "1\n2\n3\n");
    commit_all(&dir, "c1");
    let c1 = head_sha(&dir);
    write(&dir, "f.txt", "1\n2-v2\n3\n"); // c2 改第2行
    commit_all(&dir, "c2");
    write(&dir, "f.txt", "1\n2-dirty\n3\n"); // 脏:第2行改成另一个值

    let repo = Repo::open(&dir).unwrap();
    let r = repo.checkout_commit_autostash(&c1).unwrap();
    match r {
        SwitchOutcome::StashConflict { files } => {
            assert!(
                files.iter().any(|f| f.ends_with("f.txt")),
                "冲突文件应含 f.txt,实际 {files:?}"
            );
        }
        other => panic!("贴回应冲突,实际 {other:?}"),
    }
    assert!(
        std::fs::read_to_string(dir.join("f.txt"))
            .unwrap()
            .contains("<<<<<<<"),
        "f.txt 应留有冲突标记"
    );
    // stash 仍保留(贴回失败不丢改动)
    assert!(
        !repo.stashes().unwrap().is_empty(),
        "贴回冲突时 stash 应保留"
    );

    cleanup(&[&dir]);
}

#[test]
fn smart_checkout_remote_dirty_nonconflicting_creates_tracking_branch() {
    // 脏工作区检出远程分支:自动 stash → checkout -b --track → 贴回。
    let origin = bare_remote("scr-origin");
    let setup = clone(&origin, "scr-setup");
    write(&setup, "a.txt", "A\n");
    commit_all(&setup, "c1");
    git(&setup, &["push", "-q", "origin", "main"]);
    // feat 从 main 分叉(a.txt 不变),推到 origin。
    git(&setup, &["checkout", "-q", "-b", "feat"]);
    write(&setup, "feat.txt", "feat\n");
    commit_all(&setup, "feat commit");
    git(&setup, &["push", "-q", "origin", "feat"]);

    // 新克隆:含 origin/main、origin/feat,无本地 feat。
    let work = clone(&origin, "scr-work");
    write(&work, "a.txt", "A-dirty\n"); // 脏:改 a.txt(feat 中相同,贴回安全)

    let repo = Repo::open(&work).unwrap();
    let r = repo.checkout_remote_autostash("origin/feat").unwrap();
    assert!(
        matches!(r, SwitchOutcome::Switched),
        "无冲突应 Switched,实际 {r:?}"
    );

    // 已在新建的本地 feat 分支,且跟踪 origin/feat。
    assert_eq!(head_branch(&work), "feat");
    let feat = repo
        .branches()
        .unwrap()
        .into_iter()
        .find(|b| b.is_current)
        .expect("应有当前分支");
    assert_eq!(feat.name, "feat");
    assert_eq!(
        feat.upstream.as_deref(),
        Some("origin/feat"),
        "新本地分支应跟踪 origin/feat"
    );
    // feat 内容在 + 脏改动贴回。
    assert_eq!(
        std::fs::read_to_string(work.join("feat.txt")).unwrap(),
        "feat\n",
        "应有 feat 分支文件"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("a.txt")).unwrap(),
        "A-dirty\n",
        "脏改动应贴回"
    );

    cleanup(&[&origin, &setup, &work]);
}

// commit_paths(Changelist 按组提交)只提交指定路径,忽略其它已暂存改动,且能纳入未跟踪文件。
#[test]
fn commit_paths_commits_only_listed_files() {
    let dir = init_repo("clcommit");
    write(&dir, "a.txt", "a0\n");
    write(&dir, "b.txt", "b0\n");
    commit_all(&dir, "base");

    // 改 a、b,并把 b 暂存(模拟 b 属另一变更集且已 stage);再加未跟踪 c。
    write(&dir, "a.txt", "a1\n");
    write(&dir, "b.txt", "b1\n");
    git(&dir, &["add", "b.txt"]);
    write(&dir, "c.txt", "c1\n");

    let repo = Repo::open(&dir).unwrap();
    let sha = repo
        .commit_paths(
            "commit changelist A",
            &["a.txt".to_string(), "c.txt".to_string()],
            false,
        )
        .unwrap();
    assert!(!sha.is_empty());

    // HEAD 只应含 a.txt + c.txt,不含 b.txt。
    let names = String::from_utf8(
        Command::new("git")
            .args(["show", "--name-only", "--pretty=format:", "HEAD"])
            .current_dir(&dir)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(names.contains("a.txt"), "a.txt 应被提交: {names}");
    assert!(names.contains("c.txt"), "c.txt 应被提交: {names}");
    assert!(!names.contains("b.txt"), "b.txt 不应被提交: {names}");

    // b.txt 的改动仍在(未被这次提交带走)。
    let status = String::from_utf8(
        Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&dir)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(status.contains("b.txt"), "b.txt 应仍未提交: {status}");

    cleanup(&[&dir]);
}

#[test]
fn precommit_check_detects_all_kinds() {
    use gitcore::WarningKind;
    let dir = init_repo("precommit");
    // 基线提交,使后续 add 成为 vs HEAD 的暂存改动。
    write(&dir, "base.txt", "base\n");
    commit_all(&dir, "init");

    // 含密钥 / 调试残留 / TODO / 冲突标记的文件,暂存(不 commit)。
    write(
        &dir,
        "bad.rs",
        "const token = \"ghp_x\";\nconsole.log('x');\n// TODO: fix\n<<<<<<< HEAD\na\n=======\nb\n>>>>>>> br\n",
    );
    git(&dir, &["add", "bad.rs"]);

    // .env 文件(整文件告警)。
    write(&dir, ".env.local", "SECRET=x\n");
    git(&dir, &["add", ".env.local"]);

    // binary 大文件(>1MB):首位 NUL 让 git 视为 binary,diff 不展开 hunk。
    let mut big = vec![b'x'; 2 * 1024 * 1024];
    big[0] = 0;
    std::fs::write(dir.join("big.bin"), &big).unwrap();
    git(&dir, &["add", "big.bin"]);

    let repo = Repo::open(&dir).unwrap();
    let report = repo.precommit_check().unwrap();
    let kinds: Vec<_> = report.warnings.iter().map(|w| w.kind).collect();

    assert!(
        kinds.contains(&WarningKind::SensitiveInfo),
        "应检出敏感信息"
    );
    assert!(kinds.contains(&WarningKind::DebugResidue), "应检出调试残留");
    assert!(kinds.contains(&WarningKind::Todo), "应检出 TODO");
    assert!(
        kinds.contains(&WarningKind::ConflictMarker),
        "应检出冲突标记"
    );
    assert!(kinds.contains(&WarningKind::LargeFile), "应检出大文件");

    // 行级警告带行号:console.log 在 bad.rs 第 2 行。
    let debug_hit = report
        .warnings
        .iter()
        .find(|w| w.kind == WarningKind::DebugResidue)
        .unwrap();
    assert_eq!(debug_hit.line, Some(2));
    assert!(debug_hit.detail.contains("console.log"));

    // .env 文件的整文件告警无行号。
    let env_hit = report
        .warnings
        .iter()
        .find(|w| {
            w.kind == WarningKind::SensitiveInfo
                && w.file.ends_with(".env.local")
                && w.line.is_none()
        })
        .unwrap();
    assert!(env_hit.detail.contains("环境变量"));

    cleanup(&[&dir]);
}

#[test]
fn delete_remote_branch_removes_remote_ref() {
    let a = init_repo("delrmt-a");
    write(&a, "f.txt", "1");
    commit_all(&a, "c1");
    // 额外分支 topic,推到 bare remote。
    git(&a, &["branch", "topic"]);
    let remote = bare_remote("delrmt-remote");
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "origin", "main", "topic"]);
    git(&a, &["tag", "topic"]);
    git(&a, &["push", "-q", "origin", "refs/tags/topic"]);

    // 删除前:远程应有 topic。
    let before = String::from_utf8(
        Command::new("git")
            .args(["ls-remote", "--heads", "origin", "refs/heads/topic"])
            .current_dir(&a)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(!before.trim().is_empty(), "推送后远程应有 topic");

    // 删除远程 topic。
    Repo::open(&a)
        .unwrap()
        .delete_remote_branch("origin", "topic")
        .unwrap();
    assert!(
        git_out(&a, &["ls-remote", "--tags", "origin", "refs/tags/topic"])
            .contains("refs/tags/topic")
    );

    // 删除后:远程应无 topic。
    let after = String::from_utf8(
        Command::new("git")
            .args(["ls-remote", "--heads", "origin", "refs/heads/topic"])
            .current_dir(&a)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(after.trim().is_empty(), "删除后远程应无 topic: {after}");

    cleanup(&[&a, &remote]);
}

// ── 冲突类型分类 + 非内容型解决(Phase 1) ──

// 不断言成功的 git(供制造冲突合并)。
fn git_try(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success()
}

// 构造 5 类冲突所需的两个分支(both-modified / modify-delete / delete-modify /
// add-add / binary),停在 main 分支、**尚未合并**。供"经公开整合入口"的测试复用。
fn setup_conflict_branches(tag: &str) -> PathBuf {
    let a = init_repo(tag);
    write(&a, "both.txt", "1\n2\n3\n");
    write(&a, "moddel.txt", "keep\n");
    write(&a, "delmod.txt", "keep2\n");
    std::fs::write(a.join("bin.dat"), [0u8, 1, 2, 0, 3]).unwrap();
    git(&a, &["add", "."]);
    git(&a, &["commit", "-qm", "base"]);

    git(&a, &["checkout", "-q", "-b", "feature"]);
    write(&a, "both.txt", "1\nTHEIRS\n3\n");
    git(&a, &["rm", "-q", "moddel.txt"]); // theirs 删 → modify/delete
    write(&a, "delmod.txt", "theirs2\n"); // theirs 改
    write(&a, "addadd.txt", "theirs-new\n"); // theirs 新增
    std::fs::write(a.join("bin.dat"), [0u8, 1, 2, 0, 9]).unwrap();
    git(&a, &["add", "-A"]);
    git(&a, &["commit", "-qm", "feature"]);

    git(&a, &["checkout", "-q", "main"]);
    write(&a, "both.txt", "1\nOURS\n3\n");
    write(&a, "moddel.txt", "ours-mod\n"); // ours 改(对方删)
    git(&a, &["rm", "-q", "delmod.txt"]); // ours 删(对方改 → delete/modify)
    write(&a, "addadd.txt", "ours-new\n"); // ours 新增
    std::fs::write(a.join("bin.dat"), [0u8, 1, 2, 0, 7]).unwrap();
    git(&a, &["add", "-A"]);
    git(&a, &["commit", "-qm", "ours"]);
    a
}

// 一次本地 merge 同时制造五类冲突。返回处于冲突态的仓库目录。
fn setup_conflict_kinds(tag: &str) -> PathBuf {
    let a = setup_conflict_branches(tag);
    assert!(!git_try(&a, &["merge", "feature"]), "merge 应当冲突");
    a
}

#[test]
fn rerere_keeps_short_custom_markers_unmerged() {
    let dir = init_repo("short-markers");
    let file = "[id] 中文.txt";
    write(&dir, ".gitattributes", "*.txt conflict-marker-size=5\n");
    write(&dir, file, "base");
    commit_all(&dir, "base");
    git(&dir, &["checkout", "-qb", "feature"]);
    write(&dir, file, "incoming");
    commit_all(&dir, "incoming");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, file, "local");
    commit_all(&dir, "local");

    let repo = Repo::open(&dir).unwrap();
    let result = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(result, UpdateOutcome::Conflicted { .. }),
        "{result:?}"
    );
    assert_eq!(gitcore::conflicted_files(&repo).unwrap(), [Path::new(file)]);
    assert!(std::fs::read_to_string(dir.join(file))
        .unwrap()
        .starts_with("<<<<< "));
    repo.resolve_take_side(Path::new(file), Side::Theirs)
        .unwrap();
    repo.continue_update(None, false).unwrap();
    assert_eq!(std::fs::read(dir.join(file)).unwrap(), b"incoming");
    cleanup(&[&dir]);
}

// 回归:经公开整合入口 merge_branch 产生冲突后,
// modify/delete、delete/modify、二进制这些"无 <<<<<<< 标记"的冲突不得被自动吞掉。
#[test]
fn auto_resolve_does_not_swallow_non_content_conflicts() {
    let a = setup_conflict_branches("arr");
    let repo = Repo::open(&a).unwrap();
    let outcome = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Conflicted { .. }),
        "应停在冲突态,实际 {outcome:?}"
    );
    let names: Vec<PathBuf> = repo
        .conflict_state()
        .unwrap()
        .files
        .iter()
        .map(|f| f.path.clone())
        .collect();
    for f in [
        "both.txt",
        "addadd.txt",
        "moddel.txt",
        "delmod.txt",
        "bin.dat",
    ] {
        assert!(
            names.contains(&PathBuf::from(f)),
            "冲突列表应包含 {f},实际 {names:?}"
        );
    }
    cleanup(&[&a]);
}

// 回归:非 ASCII / 带空格的路径必须原样返回。git 默认 core.quotePath=true 会把这类
// 路径转义成 "\344\270\255..." ,少了 -z 就会把一个根本不存在的名字报成冲突文件,
// 之后所有按路径下发的 resolve 命令全部失配。测试里显式打开 quotePath,不受本机全局配置影响。
#[test]
fn conflicted_files_keeps_non_ascii_paths() {
    let a = init_repo("quotepath");
    git(&a, &["config", "core.quotePath", "true"]);
    let name = "\u{4e2d}\u{6587} \u{6587}\u{4ef6}.txt";
    write(&a, name, "a\nb\nc\n");
    commit_all(&a, "base");
    git(&a, &["checkout", "-qb", "feature"]);
    write(&a, name, "a\nT\nc\n");
    commit_all(&a, "theirs");
    git(&a, &["checkout", "-q", "main"]);
    write(&a, name, "a\nO\nc\n");
    commit_all(&a, "ours");
    assert!(!git_try(&a, &["merge", "feature"]), "merge 应当冲突");

    let files = gitcore::conflicted_files(&Repo::open(&a).unwrap()).unwrap();
    assert_eq!(files, vec![PathBuf::from(name)]);

    cleanup(&[&a]);
}

#[test]
fn conflict_actions_only_affect_the_literal_path() {
    let dir = init_repo("literal-path");
    let target = Path::new("[id].ts");
    let sibling = Path::new("i.ts");
    let commit_both = |contents: &str| {
        for name in [target, sibling] {
            std::fs::write(dir.join(name), contents).unwrap();
        }
        commit_all(&dir, contents);
    };
    commit_both("base");
    git(&dir, &["checkout", "-qb", "feature"]);
    commit_both("theirs");
    git(&dir, &["checkout", "-q", "main"]);
    commit_both("ours");
    assert!(!git_try(&dir, &["merge", "feature"]));
    let repo = Repo::open(&dir).unwrap();
    let untouched = std::fs::read(dir.join(sibling)).unwrap();
    repo.resolve_take_side(target, Side::Theirs).unwrap();
    assert_eq!(std::fs::read(dir.join(sibling)).unwrap(), untouched);
    assert_eq!(gitcore::conflicted_files(&repo).unwrap(), vec![sibling]);
    repo.unresolve_file(target).unwrap();
    repo.resolve_file(target, "manual").unwrap();
    assert_eq!(gitcore::conflicted_files(&repo).unwrap(), vec![sibling]);
    repo.resolve_take_side(sibling, Side::Ours).unwrap();
    repo.unresolve_file(target).unwrap();
    assert_eq!(gitcore::conflicted_files(&repo).unwrap(), vec![target]);
    repo.resolve_remove(target).unwrap();
    assert_eq!(std::fs::read(dir.join(sibling)).unwrap(), b"ours");
    cleanup(&[&dir]);
}

#[test]
fn classify_conflicts_detects_all_kinds() {
    let a = setup_conflict_kinds("ck");
    let repo = Repo::open(&a).unwrap();
    let state = repo.conflict_state().unwrap();
    assert_eq!(state.kind, IntegrationKind::Merge, "merge 进行中");

    let kind_of = |name: &str| {
        state
            .files
            .iter()
            .find(|f| f.path == Path::new(name))
            .unwrap_or_else(|| panic!("缺少冲突文件 {name}"))
            .kind
    };
    assert_eq!(kind_of("both.txt"), ConflictKind::BothModified);
    assert_eq!(kind_of("moddel.txt"), ConflictKind::ModifyDelete);
    assert_eq!(kind_of("delmod.txt"), ConflictKind::DeleteModify);
    assert_eq!(kind_of("addadd.txt"), ConflictKind::AddAdd);
    assert_eq!(kind_of("bin.dat"), ConflictKind::Binary);

    cleanup(&[&a]);
}

#[test]
fn resolve_keep_and_remove_resolve_modify_delete() {
    let a = setup_conflict_kinds("rkr");
    let repo = Repo::open(&a).unwrap();

    // modify/delete:保留本地改动。
    repo.resolve_keep(Path::new("moddel.txt")).unwrap();
    assert!(a.join("moddel.txt").exists(), "保留后文件仍在");
    // delete/modify:接受删除。
    repo.resolve_remove(Path::new("delmod.txt")).unwrap();
    assert!(!a.join("delmod.txt").exists(), "接受删除后文件应消失");

    let conflicted = repo.status().unwrap().conflicted;
    assert!(!conflicted.contains(&PathBuf::from("moddel.txt")));
    assert!(!conflicted.contains(&PathBuf::from("delmod.txt")));

    // 外部已解决后，旧窗口的保留或删除不得暂存新改动、删除新文件。
    write(&a, "moddel.txt", "new edit");
    write(&a, "delmod.txt", "new file");
    assert!(repo.resolve_keep(Path::new("moddel.txt")).is_err());
    assert!(repo.resolve_remove(Path::new("delmod.txt")).is_err());
    assert_ne!(git_out(&a, &["show", ":moddel.txt"]), "new edit");
    assert_eq!(std::fs::read(a.join("delmod.txt")).unwrap(), b"new file");

    cleanup(&[&a]);
}

#[test]
fn merge_file_regions_aligns_conflict() {
    let a = setup_conflict_kinds("mfr");
    let repo = Repo::open(&a).unwrap();
    let rs = repo.merge_file_regions(Path::new("both.txt")).unwrap();
    let kinds: Vec<_> = rs.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        vec![
            RegionKind::Unchanged,
            RegionKind::Conflict,
            RegionKind::Unchanged
        ]
    );
    assert_eq!(rs[1].ours, vec!["OURS\n"]);
    assert_eq!(rs[1].base, vec!["2\n"]);
    assert_eq!(rs[1].theirs, vec!["THEIRS\n"]);
    cleanup(&[&a]);
}

#[test]
fn resolve_take_side_picks_binary_version() {
    let a = setup_conflict_kinds("rts");
    let repo = Repo::open(&a).unwrap();

    repo.resolve_take_side(Path::new("bin.dat"), Side::Theirs)
        .unwrap();
    assert_eq!(
        std::fs::read(a.join("bin.dat")).unwrap(),
        vec![0u8, 1, 2, 0, 9],
        "应取 theirs 版本"
    );
    assert!(!repo
        .status()
        .unwrap()
        .conflicted
        .contains(&PathBuf::from("bin.dat")));

    cleanup(&[&a]);
}

#[test]
fn unresolve_without_undo_record_preserves_edits() {
    let dir = setup_conflict_kinds("missing-undo");
    let repo = Repo::open(&dir).unwrap();
    let file = Path::new("both.txt");
    repo.resolve_take_side(file, Side::Ours).unwrap();
    git(&dir, &["update-index", "--clear-resolve-undo"]);
    write(&dir, "both.txt", "edited after resolution");
    assert!(repo.unresolve_file(file).is_err());
    assert_eq!(
        std::fs::read(dir.join(file)).unwrap(),
        b"edited after resolution"
    );
    cleanup(&[&dir]);
}

// 撤销已解决:内容冲突 / add-add / 二进制都能重新回到冲突态,
// 让误点「接受某一侧」(尤其是批量)有一条不必放弃整合的退路。
#[test]
fn unresolve_restores_conflict_for_two_sided_kinds() {
    let a = setup_conflict_kinds("unr");
    let repo = Repo::open(&a).unwrap();

    for f in ["both.txt", "addadd.txt", "bin.dat"] {
        repo.resolve_take_side(Path::new(f), Side::Ours).unwrap();
        assert!(
            !repo
                .status()
                .unwrap()
                .conflicted
                .contains(&PathBuf::from(f)),
            "{f} 取一侧后应已解决"
        );

        repo.unresolve_file(Path::new(f)).unwrap();
        assert!(
            repo.status()
                .unwrap()
                .conflicted
                .contains(&PathBuf::from(f)),
            "{f} 撤销后应回到冲突态"
        );
    }

    // 撤销后分类不变,三栏 UI 仍按原类型走(add-add 无 base,不该退化成 both-modified)。
    let kinds: Vec<_> = repo
        .conflict_state()
        .unwrap()
        .files
        .into_iter()
        .filter(|f| f.path == Path::new("addadd.txt"))
        .map(|f| f.kind)
        .collect();
    assert_eq!(kinds, vec![ConflictKind::AddAdd]);

    cleanup(&[&a]);
}

// modify/delete 类缺被删那一侧的 blob,git 无从重放合并 —— 必须给出可读原因,
// 而不是把 "does not have all necessary versions" 直接抛给用户。
#[test]
fn unresolve_rejects_modify_delete_with_readable_reason() {
    let a = setup_conflict_kinds("unrmd");
    let repo = Repo::open(&a).unwrap();

    repo.resolve_keep(Path::new("moddel.txt")).unwrap();
    let err = repo
        .unresolve_file(Path::new("moddel.txt"))
        .expect_err("modify/delete 不应能撤销");
    let msg = err.to_string();
    assert!(
        msg.contains("删除") && msg.contains("放弃整合"),
        "错误应说明原因与出路,实际:{msg}"
    );
    // 失败不得留下半吊子状态:文件仍是已解决的。
    assert!(!repo
        .status()
        .unwrap()
        .conflicted
        .contains(&PathBuf::from("moddel.txt")));

    cleanup(&[&a]);
}

// ── stash 还原冲突(Phase 4) ──

// 脏工作区改动与远端推进同一行 → autostash pop 时冲突(整合本身成功)。
fn setup_stash_restore_conflict(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let a = init_repo(&format!("{tag}-a"));
    write(&a, "f.txt", "1\n2\n3\n");
    commit_all(&a, "base");
    let remote = bare_remote(&format!("{tag}-remote"));
    git(&a, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&a, &["push", "-q", "-u", "origin", "main"]);

    let b = clone(&remote, &format!("{tag}-b"));

    // 远端推进:改第 2 行。
    write(&a, "f.txt", "1\nREMOTE\n3\n");
    commit_all(&a, "a-change");
    git(&a, &["push", "-q", "origin", "main"]);

    // b 未提交改动:也改第 2 行(与远端冲突)。
    write(&b, "f.txt", "1\nLOCAL\n3\n");
    (a, remote, b)
}

#[test]
fn stash_restore_conflict_preserves_unrestored_index() {
    let (a, remote, b) = setup_stash_restore_conflict("staged-conflict");
    git(&b, &["add", "f.txt"]);
    write(&b, "f.txt", "1\nWORKING\n3\n");
    let repo = Repo::open(&b).unwrap();
    let outcome = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    assert!(matches!(
        outcome,
        UpdateOutcome::StashRestoreConflict { .. }
    ));
    let state = repo.conflict_state().unwrap();
    assert!(state.restore_warning.is_some());
    repo.resolve_take_side(Path::new("f.txt"), Side::Theirs)
        .unwrap();
    repo.finish_stash_restore(state.autostash).unwrap();
    assert_eq!(git_out(&b, &["show", "stash^2:f.txt"]), "1\nLOCAL\n3");
    assert_eq!(git_out(&b, &["show", ":f.txt"]), "1\nWORKING\n3");
    cleanup(&[&a, &remote, &b]);
}

#[test]
fn stash_restore_conflict_finish_drops_stash() {
    let (a, remote, b) = setup_stash_restore_conflict("src");
    let repo = Repo::open(&b).unwrap();

    let files = match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::StashRestoreConflict { files } => files,
        other => panic!("应当 stash 还原冲突,实际 {other:?}"),
    };
    assert_eq!(files, vec![PathBuf::from("f.txt")]);

    // 整合已 ff(无进行中整合),但仍有未合并文件。
    let cs = repo.conflict_state().unwrap();
    assert_eq!(cs.kind, IntegrationKind::None);
    assert!(!cs.files.is_empty());
    assert!(cs.autostash.is_some());
    assert!(cs.restore_warning.is_none());
    let linked = unique_dir("restore-linked");
    git(
        &b,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    let other = Repo::open(&linked).unwrap();
    assert!(other.conflict_state().unwrap().autostash.is_none());
    other.finish_stash_restore(cs.autostash.clone()).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 1);
    cleanup(&[&linked]);

    // 解决(保留本地)→ finish 丢弃 autostash,改动留在工作区。
    repo.resolve_file(Path::new("f.txt"), "1\nLOCAL\n3\n")
        .unwrap();
    let reopened = Repo::open(&b).unwrap();
    assert!(reopened.conflict_state().unwrap().autostash.is_some());
    // 另一条 stash 把本次记录挤到 stash@{1}，仍应只清理已经贴回的那条。
    let sha = git_out(&b, &["stash", "create"]);
    git(&b, &["stash", "store", "-m", "other", &sha]);
    assert_eq!(repo.stashes().unwrap().len(), 2);
    reopened.finish_stash_restore(cs.autostash.clone()).unwrap();
    reopened.finish_stash_restore(cs.autostash).unwrap();
    assert!(reopened.conflict_state().unwrap().autostash.is_none());
    assert_eq!(repo.stashes().unwrap().len(), 1);
    assert_eq!(repo.stashes().unwrap()[0].message, "other");
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nLOCAL\n3\n"
    );

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn stash_restore_conflict_abort_keeps_stash() {
    let (a, remote, b) = setup_stash_restore_conflict("sra");
    let repo = Repo::open(&b).unwrap();

    match repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap()
    {
        UpdateOutcome::StashRestoreConflict { .. } => {}
        other => panic!("应当 stash 还原冲突,实际 {other:?}"),
    };

    let before_abort = repo.conflict_state().unwrap().autostash;
    repo.abort_stash_restore().unwrap();
    let st = repo.status().unwrap();
    assert!(st.conflicted.is_empty(), "abort 后应无冲突");
    assert_eq!(
        std::fs::read_to_string(b.join("f.txt")).unwrap(),
        "1\nREMOTE\n3\n",
        "abort 回到整合后的状态"
    );
    assert!(
        !repo.stashes().unwrap().is_empty(),
        "abort 应保留 stash(原始改动可重试)"
    );
    assert!(repo.conflict_state().unwrap().autostash.is_none());
    write(&b, "f.txt", "new edit\n");
    assert!(repo.abort_stash_restore().is_err());
    assert_eq!(std::fs::read(b.join("f.txt")).unwrap(), b"new edit\n");
    repo.finish_stash_restore(before_abort).unwrap();
    repo.finish_stash_restore(None).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 1);

    cleanup(&[&a, &remote, &b]);
}

#[test]
fn failed_branch_integration_restores_dirty_files() {
    let dir = init_repo("failed-branch");
    write(&dir, "tracked", "base");
    commit_all(&dir, "base");
    write(&dir, "tracked", "local");
    write(&dir, "untracked", "new");
    let repo = Repo::open(&dir).unwrap();
    let opts = UpdateOptions::default();
    assert!(repo.merge_branch("no-such-branch", &opts).is_err());
    assert!(repo.rebase_branch("no-such-branch", &opts).is_err());
    assert_eq!(std::fs::read(dir.join("tracked")).unwrap(), b"local");
    assert_eq!(std::fs::read(dir.join("untracked")).unwrap(), b"new");
    assert!(repo.stashes().unwrap().is_empty());
    cleanup(&[&dir]);
}

#[test]
fn stash_restore_untracked_collision_preserves_backup() {
    for text_conflict in [false, true] {
        let dir = init_repo("stash-collision");
        write(&dir, "f.txt", "base\n");
        commit_all(&dir, "base");
        git(&dir, &["checkout", "-qb", "feature"]);
        write(&dir, "f.txt", "target\n");
        write(&dir, "new.txt", "tracked\n");
        commit_all(&dir, "target");
        git(&dir, &["checkout", "-q", "main"]);
        write(&dir, "new.txt", "untracked\n");
        if text_conflict {
            write(&dir, "f.txt", "local\n");
        }
        let repo = Repo::open(&dir).unwrap();
        let result = repo.merge_branch("feature", &UpdateOptions::default());
        if text_conflict {
            assert!(matches!(
                result,
                Ok(UpdateOutcome::StashRestoreConflict { .. })
            ));
            assert_eq!(git_out(&dir, &["show", ":3:f.txt"]), "local");
            repo.resolve_take_side(Path::new("f.txt"), Side::Theirs)
                .unwrap();
        } else {
            assert!(result.unwrap_err().to_string().contains("new.txt"));
            assert!(repo.stash_pop("stash@{0}").is_err());
        }
        let reopened = Repo::open(&dir).unwrap();
        let state = reopened.conflict_state().unwrap();
        assert_eq!(state.autostash.is_some(), text_conflict);
        if text_conflict {
            assert!(state.restore_warning.unwrap().contains("new.txt"));
        }
        reopened
            .finish_stash_restore(state.autostash.clone())
            .unwrap();
        reopened.finish_stash_restore(state.autostash).unwrap();
        assert!(reopened.conflict_state().unwrap().autostash.is_none());
        assert_eq!(std::fs::read(dir.join("new.txt")).unwrap(), b"tracked\n");
        assert_eq!(git_out(&dir, &["show", "stash@{0}^3:new.txt"]), "untracked");
        cleanup(&[&dir]);
    }
}

#[test]
fn remote_add_list_seturl_remove_roundtrip() {
    let dir = init_repo("remote");
    write(&dir, "a.txt", "v1\n");
    commit_all(&dir, "c1");
    let repo = Repo::open(&dir).unwrap();

    // 初始无 remote。
    assert!(repo.list_remotes().unwrap().is_empty(), "初始应无 remote");

    // 添加 → 列出可见。
    repo.add_remote("origin", "https://example.com/a.git")
        .unwrap();
    repo.add_remote("fork", "https://example.com/b.git")
        .unwrap();
    let remotes = repo.list_remotes().unwrap();
    assert_eq!(remotes.len(), 2, "应有 2 个 remote");
    let origin = remotes.iter().find(|r| r.name == "origin").unwrap();
    assert_eq!(origin.url, "https://example.com/a.git");
    assert_eq!(
        origin.push_url, "https://example.com/a.git",
        "未单设 push 时等于 fetch"
    );

    // 改 URL 生效。
    repo.set_remote_url("origin", "https://example.com/new.git")
        .unwrap();
    let origin = repo
        .list_remotes()
        .unwrap()
        .into_iter()
        .find(|r| r.name == "origin")
        .unwrap();
    assert_eq!(origin.url, "https://example.com/new.git");

    // 删除后消失。
    repo.remove_remote("fork").unwrap();
    let remotes = repo.list_remotes().unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");

    // 删不存在的 remote 报错。
    assert!(
        repo.remove_remote("nope").is_err(),
        "删不存在的 remote 应报错"
    );

    cleanup(&[&dir]);
}

#[test]
fn clean_preview_then_force_removes_untracked() {
    let dir = init_repo("clean");
    write(&dir, "tracked.txt", "keep\n");
    commit_all(&dir, "c1");
    // 造未跟踪文件 + 未跟踪目录。用不带常见 gitignore 扩展名的文件名
    //(用户全局 gitignore 可能忽略 *.tmp/*.log,而 clean 不删被忽略的文件)。
    write(&dir, "junk1", "x\n");
    write(&dir, "junk2", "y\n");
    std::fs::create_dir(dir.join("build")).unwrap();
    write(&dir, "build/out", "bin\n");
    let repo = Repo::open(&dir).unwrap();

    // 预览(不含目录):只列顶层未跟踪文件,不删。
    let preview = repo.clean_preview(false).unwrap();
    assert!(preview.contains(&PathBuf::from("junk1")));
    assert!(preview.contains(&PathBuf::from("junk2")));
    assert!(dir.join("junk1").exists(), "预览不删文件");

    // 预览(含目录):应包含 build/。
    let preview_d = repo.clean_preview(true).unwrap();
    assert!(
        preview_d.iter().any(|p| p.starts_with("build")),
        "含目录预览应包含 build/,实际 {preview_d:?}"
    );

    // 强制清理(含目录):删除后未跟踪全消失,tracked 保留。
    let n = repo.clean_force(true).unwrap();
    assert!(n >= 2, "应删除至少 2 项,实际 {n}");
    assert!(!dir.join("junk1").exists());
    assert!(!dir.join("build").exists(), "空目录也被清理");
    assert!(dir.join("tracked.txt").exists(), "已跟踪文件保留");
    assert!(
        repo.clean_preview(true).unwrap().is_empty(),
        "清理后预览为空"
    );

    cleanup(&[&dir]);
}

// ========== 危险操作统一撤销(undo) ==========

fn git_out(dir: &PathBuf, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn undo_soft_reset_restores_head_and_keeps_worktree() {
    let dir = init_repo("undo-reset-soft");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");
    let c1 = git_out(&dir, &["rev-parse", "HEAD"]);
    write(&dir, "a.txt", "v2");
    commit_all(&dir, "c2");
    let c2 = git_out(&dir, &["rev-parse", "HEAD"]);
    // 未提交改动:soft reset 及其撤销都不应动它(撤销必须按原 mode,hard 会误杀)
    write(&dir, "b.txt", "dirty");

    let repo = Repo::open(&dir).unwrap();
    let undo = repo.reset(&c1, gitcore::ResetMode::Soft).unwrap();
    assert_eq!(git_out(&dir, &["rev-parse", "HEAD"]), c1);

    repo.undo(&undo).unwrap();
    assert_eq!(
        git_out(&dir, &["rev-parse", "HEAD"]),
        c2,
        "撤销回到操作前 HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "dirty",
        "soft 撤销不动工作区"
    );

    cleanup(&[&dir]);
}

#[test]
fn undo_hard_reset_restores_head_and_content() {
    let dir = init_repo("undo-reset-hard");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");
    let c1 = git_out(&dir, &["rev-parse", "HEAD"]);
    write(&dir, "a.txt", "v2");
    commit_all(&dir, "c2");
    let c2 = git_out(&dir, &["rev-parse", "HEAD"]);

    let repo = Repo::open(&dir).unwrap();
    let undo = repo.reset(&c1, gitcore::ResetMode::Hard).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v1");

    repo.undo(&undo).unwrap();
    assert_eq!(git_out(&dir, &["rev-parse", "HEAD"]), c2);
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "v2",
        "hard 撤销连内容一起回来"
    );

    cleanup(&[&dir]);
}

#[test]
fn undo_delete_branch_recreates_at_tip() {
    let dir = init_repo("undo-delbr");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");
    git(&dir, &["branch", "feat"]);
    let tip = git_out(&dir, &["rev-parse", "feat"]);

    let repo = Repo::open(&dir).unwrap();
    let undo = repo.delete_branch("feat").unwrap();
    assert_eq!(git_out(&dir, &["branch", "--list", "feat"]), "", "分支已删");

    repo.undo(&undo).unwrap();
    assert_eq!(
        git_out(&dir, &["rev-parse", "feat"]),
        tip,
        "撤销在原 tip 重建同名分支"
    );

    cleanup(&[&dir]);
}

#[test]
fn undo_stash_drop_restores_entry_with_message() {
    let dir = init_repo("undo-stashdrop");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");
    write(&dir, "a.txt", "v2");
    git(&dir, &["stash", "push", "-m", "我的储藏"]);

    let repo = Repo::open(&dir).unwrap();
    // 不变量:回存后与 drop 前完全一致(message 语义是原始 reflog subject,含 "On <branch>: " 前缀)
    let before = repo.stashes().unwrap();
    assert_eq!(before.len(), 1);

    let undo = repo.stash_drop("stash@{0}").unwrap();
    assert!(repo.stashes().unwrap().is_empty(), "drop 后列表为空");

    repo.undo(&undo).unwrap();
    let list = repo.stashes().unwrap();
    assert_eq!(list.len(), 1, "撤销塞回列表");
    assert_eq!(list[0].message, before[0].message, "消息与 drop 前一致");
    assert!(list[0].message.contains("我的储藏"));

    cleanup(&[&dir]);
}

#[test]
fn undo_discard_restores_tracked_and_untracked() {
    let dir = init_repo("undo-discard");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");
    write(&dir, "a.txt", "v2");
    write(&dir, "new.txt", "brand-new");

    let repo = Repo::open(&dir).unwrap();
    let undo = repo
        .discard(&[Path::new("a.txt"), Path::new("new.txt")])
        .unwrap()
        .expect("有实际改动应返回撤销凭据");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "v1");
    assert!(!dir.join("new.txt").exists(), "untracked 已被丢弃");

    repo.undo(&undo).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "v2",
        "tracked 改动找回"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("new.txt")).unwrap(),
        "brand-new",
        "untracked 也找回"
    );
    assert!(
        repo.stashes().unwrap().is_empty(),
        "撤销成功后兜底 stash 条目已删,不留残余"
    );

    cleanup(&[&dir]);
}

#[test]
fn undo_discard_none_when_no_changes() {
    let dir = init_repo("undo-discard-noop");
    write(&dir, "a.txt", "v1");
    commit_all(&dir, "c1");

    let repo = Repo::open(&dir).unwrap();
    let undo = repo.discard(&[Path::new("a.txt")]).unwrap();
    assert!(undo.is_none(), "无改动 → 无凭据,不出撤销按钮");

    cleanup(&[&dir]);
}

// 回归:已有无关 stash 时,对无改动路径 discard 不得把栈顶那个旧 stash 记成撤销凭据
// (旧实现靠匹配 "No local changes" 判断,本地化的 git 输出译文时会误判)。
#[test]
fn undo_discard_none_when_no_changes_with_existing_stash() {
    let dir = init_repo("undo-discard-noop-stash");
    write(&dir, "a.txt", "v1");
    write(&dir, "b.txt", "v1");
    commit_all(&dir, "c1");
    write(&dir, "b.txt", "unrelated");
    git(&dir, &["stash", "push", "-m", "unrelated"]);

    let repo = Repo::open(&dir).unwrap();
    let undo = repo.discard(&[Path::new("a.txt")]).unwrap();
    assert!(undo.is_none(), "无改动 → 无凭据,不能指向无关的旧 stash");

    cleanup(&[&dir]);
}

// ========== 多仓合并拓扑图增量分页(回归:loadMore 卡死) ==========
// split_window 曾漏截 max_count:多仓合并路径每仓各取 skip+max_count,归并总量翻倍,
// 且超出 skip+max_count 的尾部不稳定 → 前端 loadMore 的 anchor 永远失配,列表数量钉死。
// 此测试钉死两个症状:① 每页返回正好 max_count 条(非仓数倍);② 增量 anchor 稳定匹配;
// ③ 增量拼接 == 全量前缀。
#[test]
fn merged_topology_incremental_windows_stable() {
    let main = init_repo("loadmore-main");
    write(&main, "a", "1");
    commit_all(&main, "c1");
    write(&main, "a", "2");
    commit_all(&main, "c2");
    write(&main, "a", "3");
    commit_all(&main, "c3");

    let sub = init_repo("loadmore-sub");
    write(&sub, "b", "1");
    commit_all(&sub, "s1");
    write(&sub, "b", "2");
    commit_all(&sub, "s2");
    write(&sub, "b", "3");
    commit_all(&sub, "s3");
    write(&sub, "b", "4");
    commit_all(&sub, "s4");

    let sub_url = sub.to_string_lossy().to_string();
    git(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &sub_url,
            "sub",
        ],
    );
    commit_all(&main, "add-sub");
    write(&main, "a", "4");
    commit_all(&main, "c4");
    write(&main, "a", "5");
    commit_all(&main, "c5");
    write(&main, "a", "6");
    commit_all(&main, "c6");

    let repo = Repo::open(&main).unwrap();
    const PAGE: usize = 3;
    let mk = |skip: usize| gitcore::LogOptions {
        max_count: PAGE,
        skip,
        ..Default::default()
    };

    // 全量基准(取数深度足够覆盖全部提交)
    let full = repo
        .log_multi_root_topology(&gitcore::LogOptions {
            max_count: 100,
            skip: 0,
            ..Default::default()
        })
        .unwrap();
    let full_shas: Vec<String> = full
        .commits
        .iter()
        .map(|c| c.entry.full_sha.clone())
        .collect();
    assert!(
        full_shas.len() >= PAGE * 3,
        "fixture 至少 {} 条,实际 {}",
        PAGE * 3,
        full_shas.len()
    );

    // R1 首页:正好 PAGE 条,无 anchor
    let r1 = repo.log_multi_root_topology(&mk(0)).unwrap();
    assert_eq!(
        r1.commits.len(),
        PAGE,
        "首页应正好 {PAGE} 条(bug 时为仓数倍)"
    );
    assert!(r1.anchor.is_none(), "首页无 anchor");
    let mut held: Vec<String> = r1
        .commits
        .iter()
        .map(|c| c.entry.full_sha.clone())
        .collect();

    // R2:正好 PAGE 条,anchor 匹配已持有末条(bug 时永远失配)
    let r2 = repo.log_multi_root_topology(&mk(PAGE)).unwrap();
    assert_eq!(r2.commits.len(), PAGE, "第二页应正好 {PAGE} 条");
    assert_eq!(
        r2.anchor.as_deref(),
        held.last().map(|s| s.as_str()),
        "anchor 必须匹配前端持有的末条"
    );
    held.extend(r2.commits.iter().map(|c| c.entry.full_sha.clone()));

    // R3:同上
    let r3 = repo.log_multi_root_topology(&mk(PAGE * 2)).unwrap();
    assert_eq!(r3.commits.len(), PAGE, "第三页应正好 {PAGE} 条");
    assert_eq!(
        r3.anchor.as_deref(),
        held.last().map(|s| s.as_str()),
        "第三页 anchor 失配"
    );
    held.extend(r3.commits.iter().map(|c| c.entry.full_sha.clone()));

    // 增量拼接 == 全量前缀
    assert_eq!(
        held,
        full_shas[..PAGE * 3].to_vec(),
        "增量拼接必须等于全量前缀"
    );

    cleanup(&[&main, &sub]);
}

#[test]
fn load_workspace_expands_single_and_multi_root_trees() {
    let base = unique_dir("load-workspace");
    let dep = init_repo("load-ws-dep");
    let module = init_repo("load-ws-module");
    write(&dep, "d.txt", "v1");
    commit_all(&dep, "dep init");
    let add_submodule = |parent: &PathBuf, source: &Path, path: &str| {
        git(
            parent,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                source.to_str().unwrap(),
                path,
            ],
        );
        commit_all(parent, "add sub");
    };
    add_submodule(&module, &dep, "nested-dep");
    let app = base.join("app");
    let docs = base.join("docs");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&docs).unwrap();
    git(&app, &["init", "-q", "-b", "main"]);
    git(&app, &["config", "user.email", "t@t"]);
    git(&app, &["config", "user.name", "t"]);
    add_submodule(&app, &module, "libs/mod");
    git(&docs, &["init", "-q", "-b", "main"]);
    git(&docs, &["config", "user.email", "t@t"]);
    git(&docs, &["config", "user.name", "t"]);
    write(&docs, "README.md", "hi");
    commit_all(&docs, "docs init");

    // 1) 单仓展开: 未初始化嵌套子模块保留顺序与状态
    let single = gitcore::load_workspace(&app).unwrap();
    assert!(!single.is_workspace());
    assert_eq!(single.repos.len(), 3);
    assert!(single.repos[0].is_main);
    assert_eq!(single.repos[0].depth, 0);
    assert!(single.repos[0].is_initialized());
    assert_eq!(single.repos[1].label, "libs/mod");
    assert!(!single.repos[1].is_main);
    assert_eq!(single.repos[1].depth, 1);
    assert_eq!(
        single.repos[1]
            .parent_path
            .as_deref()
            .map(|p| p.canonicalize().unwrap()),
        Some(app.canonicalize().unwrap())
    );
    assert_eq!(
        single.repos[1].sub_rel_path.as_deref(),
        Some(Path::new("libs/mod"))
    );
    assert!(single.repos[1].is_initialized());
    assert_eq!(single.repos[2].label, "libs/mod/nested-dep");
    assert_eq!(single.repos[2].depth, 2);
    assert!(!single.repos[2].is_initialized());
    assert!(single.repos[2].is_available());

    // 初始化嵌套子模块后再次展开: 全部已初始化
    git(
        &app,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--recursive",
        ],
    );
    let single_inited = gitcore::load_workspace(&app).unwrap();
    assert!(single_inited.repos.iter().all(|r| r.is_initialized()));

    // 2) 多仓展开: 按根仓顺序 DFS 展开, 所有节点 is_main == false
    let multi = gitcore::load_workspace(&base).unwrap();
    assert!(multi.is_workspace());
    let labels: Vec<&str> = multi.repos.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["app", "app/libs/mod", "app/libs/mod/nested-dep", "docs"]
    );
    assert!(multi.repos.iter().all(|r| !r.is_main));
    let depths: Vec<usize> = multi.repos.iter().map(|r| r.depth).collect();
    assert_eq!(depths, vec![0, 1, 2, 0]);

    cleanup(&[&base, &dep, &module]);
}

// ── 冲突面板压测回归测试 ──

#[test]
fn single_sided_binary_conflict_classified_as_binary_and_not_swallowed() {
    let a = init_repo("single-bin");
    write(&a, "f.bin", "base text\n");
    commit_all(&a, "base");

    git(&a, &["checkout", "-qb", "feature"]);
    std::fs::write(a.join("f.bin"), b"theirs\0binary\n").unwrap();
    commit_all(&a, "theirs-bin");

    git(&a, &["checkout", "-q", "main"]);
    write(&a, "f.bin", "ours text\n");
    commit_all(&a, "ours-text");

    let repo = Repo::open(&a).unwrap();
    let outcome = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Conflicted { .. }),
        "单侧二进制冲突不应被静默吞并,实际 {outcome:?}"
    );
    let cs = repo.conflict_state().unwrap();
    assert_eq!(cs.files.len(), 1);
    assert_eq!(cs.files[0].kind, ConflictKind::Binary);

    repo.resolve_take_side(Path::new("f.bin"), Side::Theirs)
        .unwrap();
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert_eq!(std::fs::read(a.join("f.bin")).unwrap(), b"theirs\0binary\n");
    cleanup(&[&a]);
}

#[test]
fn non_utf8_conflict_classified_as_binary_and_preserves_bytes() {
    let a = init_repo("non-utf8");
    let gbk_base: &[u8] = b"\xd6\xd0\xce\xc4 base\n";
    let gbk_ours: &[u8] = b"\xd6\xd0\xce\xc4 ours\n";
    let gbk_theirs: &[u8] = b"\xd6\xd0\xce\xc4 theirs\n";
    std::fs::write(a.join("enc.txt"), gbk_base).unwrap();
    commit_all(&a, "base");

    git(&a, &["checkout", "-qb", "feature"]);
    std::fs::write(a.join("enc.txt"), gbk_theirs).unwrap();
    commit_all(&a, "theirs");

    git(&a, &["checkout", "-q", "main"]);
    std::fs::write(a.join("enc.txt"), gbk_ours).unwrap();
    commit_all(&a, "ours");

    let repo = Repo::open(&a).unwrap();
    let outcome = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Conflicted { .. }),
        "GBK 冲突不应报 UTF-8 错误中断,实际 {outcome:?}"
    );
    let cs = repo.conflict_state().unwrap();
    assert_eq!(cs.files[0].kind, ConflictKind::Binary);
    assert!(
        repo.merge_file_regions(Path::new("enc.txt")).is_err(),
        "非 UTF-8 不应走 lossy 三栏"
    );

    repo.resolve_take_side(Path::new("enc.txt"), Side::Theirs)
        .unwrap();
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert_eq!(std::fs::read(a.join("enc.txt")).unwrap(), gbk_theirs);
    cleanup(&[&a]);
}

#[test]
fn submodule_pointer_conflict_classified_and_resolvable_via_take_side() {
    let sub_src = init_repo("sub-ptr-src");
    write(&sub_src, "s.txt", "v1\n");
    commit_all(&sub_src, "s1");

    let main = init_repo("sub-ptr-main");
    let sub_url = sub_src.to_string_lossy().to_string();
    git(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &sub_url,
            "sub",
        ],
    );
    git(&main.join("sub"), &["config", "user.email", "t@t"]);
    git(&main.join("sub"), &["config", "user.name", "t"]);
    commit_all(&main, "add-sub");

    git(&main, &["checkout", "-qb", "feature"]);
    write(&main.join("sub"), "s.txt", "v2-theirs\n");
    commit_all(&main.join("sub"), "s2-theirs");
    git(&main, &["add", "sub"]);
    git(&main, &["commit", "-qm", "sub-theirs"]);

    git(&main, &["checkout", "-q", "main"]);
    git(&main.join("sub"), &["checkout", "-q", "HEAD~1"]);
    write(&main.join("sub"), "s.txt", "v2-ours\n");
    commit_all(&main.join("sub"), "s2-ours");
    git(&main, &["add", "sub"]);
    git(&main, &["commit", "-qm", "sub-ours"]);

    let repo = Repo::open(&main).unwrap();
    let outcome = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Conflicted { .. }),
        "子模块指针冲突应返回 Conflicted 而非 EISDIR,实际 {outcome:?}"
    );
    let cs = repo.conflict_state().unwrap();
    let sub = Path::new("sub");
    let sub_cf = cs.files.iter().find(|f| f.path == sub).unwrap();
    assert_eq!(sub_cf.kind, ConflictKind::Submodule);
    assert!(repo.merge_file_regions(sub).is_err());

    let ours = git_out(&main, &["rev-parse", ":2:sub"]);
    let theirs = git_out(&main, &["rev-parse", ":3:sub"]);
    assert_ne!(ours, theirs);
    repo.resolve_take_side(sub, Side::Theirs).unwrap();
    assert_eq!(git_out(&main, &["rev-parse", ":sub"]), theirs);
    assert_eq!(git_out(&main.join(sub), &["rev-parse", "HEAD"]), ours);
    repo.unresolve_file(sub).unwrap();
    assert_eq!(git_out(&main, &["rev-parse", ":2:sub"]), ours);
    assert_eq!(git_out(&main, &["rev-parse", ":3:sub"]), theirs);
    repo.resolve_take_side(sub, Side::Ours).unwrap();
    assert_eq!(git_out(&main, &["rev-parse", ":sub"]), ours);
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    cleanup(&[&main, &sub_src]);
}

#[cfg(unix)]
#[test]
fn symlink_conflict_broken_and_valid_not_swallowed() {
    use std::os::unix::fs::symlink;

    for (tag, create_target) in [("sym-broken", false), ("sym-valid", true)] {
        let a = init_repo(tag);
        if create_target {
            write(&a, "t1.txt", "target1\n");
            write(&a, "t2.txt", "target2\n");
        }
        symlink("base-target", a.join("link")).unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-qm", "base"]);

        git(&a, &["checkout", "-qb", "feature"]);
        std::fs::remove_file(a.join("link")).unwrap();
        symlink(
            if create_target { "t2.txt" } else { "missing2" },
            a.join("link"),
        )
        .unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-qm", "theirs"]);

        git(&a, &["checkout", "-q", "main"]);
        std::fs::remove_file(a.join("link")).unwrap();
        symlink(
            if create_target { "t1.txt" } else { "missing1" },
            a.join("link"),
        )
        .unwrap();
        git(&a, &["add", "-A"]);
        git(&a, &["commit", "-qm", "ours"]);

        let repo = Repo::open(&a).unwrap();
        let outcome = repo
            .merge_branch("feature", &UpdateOptions::default())
            .unwrap();
        assert!(
            matches!(outcome, UpdateOutcome::Conflicted { .. }),
            "{tag}: symlink 冲突不应报错或静默吞并,实际 {outcome:?}"
        );
        let cs = repo.conflict_state().unwrap();
        assert_eq!(cs.files[0].kind, ConflictKind::Symlink);
        assert!(repo.read_conflict(Path::new("link")).is_err());

        repo.resolve_take_side(Path::new("link"), Side::Theirs)
            .unwrap();
        repo.unresolve_file(Path::new("link")).unwrap();
        let link = std::fs::read_link(a.join("link")).unwrap();
        assert_eq!(
            link,
            Path::new(if create_target { "t2.txt" } else { "missing2" })
        );
        repo.resolve_take_side(Path::new("link"), Side::Ours)
            .unwrap();
        assert!(matches!(
            repo.continue_update(None, false).unwrap(),
            UpdateOutcome::Resolved
        ));
        cleanup(&[&a]);
    }
}

#[test]
fn rename_rename_and_df_conflicts_classified_and_resolvable() {
    let a = init_repo("rr-df");
    write(&a, "orig.txt", "line1\nline2\n");
    commit_all(&a, "base");

    git(&a, &["checkout", "-qb", "feature"]);
    git(&a, &["mv", "orig.txt", "b.txt"]);
    commit_all(&a, "rename-b");

    git(&a, &["checkout", "-q", "main"]);
    git(&a, &["mv", "orig.txt", "a.txt"]);
    commit_all(&a, "rename-a");

    let repo = Repo::open(&a).unwrap();
    let outcome = repo
        .merge_branch("feature", &UpdateOptions::default())
        .unwrap();
    assert!(
        matches!(outcome, UpdateOutcome::Conflicted { .. }),
        "rename/rename 应返回 Conflicted 而非 ENOENT,实际 {outcome:?}"
    );
    let cs = repo.conflict_state().unwrap();
    let kind_of = |p: &str| {
        cs.files
            .iter()
            .find(|f| f.path == Path::new(p))
            .map(|f| f.kind)
    };
    assert_eq!(kind_of("a.txt"), Some(ConflictKind::AddedByUs));
    assert_eq!(kind_of("b.txt"), Some(ConflictKind::AddedByThem));
    assert_eq!(kind_of("orig.txt"), Some(ConflictKind::BothDeleted));

    repo.resolve_keep(Path::new("a.txt")).unwrap();
    repo.resolve_remove(Path::new("b.txt")).unwrap();
    repo.resolve_remove(Path::new("orig.txt")).unwrap();
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    cleanup(&[&a]);
}

#[test]
fn concurrent_resolve_and_unresolve_do_not_fail_with_index_lock() {
    let a = init_repo("conc-lock");
    write(&a, "f0.txt", "a\nb\nc\n");
    write(&a, "f1.txt", "x\ny\nz\n");
    commit_all(&a, "base");

    git(&a, &["checkout", "-qb", "feature"]);
    write(&a, "f0.txt", "a\nT0\nc\n");
    write(&a, "f1.txt", "x\nT1\nz\n");
    commit_all(&a, "theirs");

    git(&a, &["checkout", "-q", "main"]);
    write(&a, "f0.txt", "a\nO0\nc\n");
    write(&a, "f1.txt", "x\nO1\nz\n");
    commit_all(&a, "ours");

    assert!(!git_try(&a, &["merge", "feature"]));

    for _ in 0..20 {
        let r0 = Repo::open(&a).unwrap();
        let r1 = Repo::open(&a).unwrap();
        let t0 = std::thread::spawn(move || r0.resolve_take_side(Path::new("f0.txt"), Side::Ours));
        let t1 =
            std::thread::spawn(move || r1.resolve_take_side(Path::new("f1.txt"), Side::Theirs));
        t0.join()
            .unwrap()
            .expect("并发 resolve f0 不应撞 index.lock");
        t1.join()
            .unwrap()
            .expect("并发 resolve f1 不应撞 index.lock");

        let r2 = Repo::open(&a).unwrap();
        r2.unresolve_file(Path::new("f0.txt")).unwrap();
        r2.unresolve_file(Path::new("f1.txt")).unwrap();
    }

    // 并发 unresolve 与 continue_update:continue 要么在 unresolve 前完成,要么安全返回 Conflicted。
    let repo = Repo::open(&a).unwrap();
    repo.resolve_take_side(Path::new("f0.txt"), Side::Ours)
        .unwrap();
    repo.resolve_take_side(Path::new("f1.txt"), Side::Theirs)
        .unwrap();
    let ru = Repo::open(&a).unwrap();
    let rc = Repo::open(&a).unwrap();
    let tu = std::thread::spawn(move || ru.unresolve_file(Path::new("f0.txt")));
    let tc = std::thread::spawn(move || rc.continue_update(None, false));
    tu.join().unwrap().unwrap();
    let cont_res = tc.join().unwrap().unwrap();
    assert!(matches!(
        cont_res,
        UpdateOutcome::Conflicted { .. } | UpdateOutcome::Resolved
    ));
    cleanup(&[&a]);
}

#[test]
fn cherry_pick_and_revert_empty_resolution_continue_succeeds() {
    // CherryPick:解决为与 HEAD 相同 -> continue 自动 --skip 完成。
    let a = init_repo("cp-empty");
    write(&a, "f.txt", "base\n");
    commit_all(&a, "base");
    git(&a, &["checkout", "-qb", "feature"]);
    write(&a, "f.txt", "change\n");
    commit_all(&a, "feat");
    git(&a, &["checkout", "-q", "main"]);
    write(&a, "f.txt", "change\n");
    write(&a, "other.txt", "x\n");
    commit_all(&a, "main-same");
    // 让 topic 分支上造一个必然冲突但最终解决为 HEAD 的场景。
    git(&a, &["checkout", "-qb", "topic", "HEAD~1"]);
    write(&a, "f.txt", "topic\n");
    commit_all(&a, "topic-change");
    let topic_sha = git_out(&a, &["rev-parse", "HEAD"]);
    git(&a, &["checkout", "-q", "main"]);
    let repo = Repo::open(&a).unwrap();
    let o = repo.cherry_pick(&topic_sha).unwrap();
    assert!(matches!(o, UpdateOutcome::Conflicted { .. }));
    repo.resolve_take_side(Path::new("f.txt"), Side::Ours)
        .unwrap();
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert!(!a.join(".git/CHERRY_PICK_HEAD").exists());
    cleanup(&[&a]);

    // Revert:解决为与 HEAD 相同 -> continue 自动 --skip 完成。
    let b = init_repo("rev-empty");
    write(&b, "f.txt", "base\n");
    commit_all(&b, "base");
    write(&b, "f.txt", "c1\n");
    commit_all(&b, "c1");
    let c1_sha = git_out(&b, &["rev-parse", "HEAD"]);
    write(&b, "f.txt", "c2\n");
    commit_all(&b, "c2");
    let repo_b = Repo::open(&b).unwrap();
    let o = repo_b.revert(&c1_sha).unwrap();
    assert!(matches!(o, UpdateOutcome::Conflicted { .. }));
    repo_b
        .resolve_take_side(Path::new("f.txt"), Side::Ours)
        .unwrap();
    assert!(matches!(
        repo_b.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    assert!(!b.join(".git/REVERT_HEAD").exists());
    cleanup(&[&b]);
}

#[test]
fn autostash_same_process_unique_labels_keep_unapplied_backups() {
    let (a, remote, b) = setup_conflict("stash-uniq");
    let repo = Repo::open(&b).unwrap();

    // 第一次 autostash 冲突(保留 stash1)
    write(&b, "dirty1.txt", "dirty1\n");
    let o1 = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    let s1 = match o1 {
        UpdateOutcome::Conflicted {
            autostash: Some(s), ..
        } => s,
        other => panic!("预期 Conflicted + autostash,实际 {other:?}"),
    };
    git(&b, &["merge", "--abort"]);

    // 原生 abort 未贴回的储藏不能被无参数的 continue 误删。
    assert!(repo.conflict_state().unwrap().autostash.is_none());
    repo.finish_stash_restore(None).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 1);

    // 相同分支再次合并时工作区干净，旧储藏不能被新整合认领。
    let clean = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    assert!(matches!(
        clean,
        UpdateOutcome::Conflicted {
            autostash: None,
            ..
        }
    ));
    assert!(repo.conflict_state().unwrap().autostash.is_none());
    assert!(repo.abort_update(Some(s1.clone())).is_err());
    repo.abort_update(None).unwrap();
    assert!(!b.join("dirty1.txt").exists());

    // 第二次 autostash 冲突(保留 stash2,与 stash1 同进程)
    write(&b, "dirty2.txt", "dirty2\n");
    let o2 = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    let s2 = match o2 {
        UpdateOutcome::Conflicted {
            autostash: Some(s), ..
        } => s,
        other => panic!("预期 Conflicted + autostash,实际 {other:?}"),
    };
    assert_ne!(s1.label, s2.label, "同进程两次 autostash label 必须唯一");

    git(&b, &["merge", "--abort"]);
    let before = repo.stashes().unwrap();
    assert_eq!(before.len(), 2);

    // 即使旧请求仍持有 s1 的标签，两个储藏都没有贴回，均需保留。
    repo.finish_stash_restore(Some(s1.clone())).unwrap();
    let after = repo.stashes().unwrap();
    assert_eq!(after.len(), 2);
    assert!(after.iter().any(|entry| entry.message.contains(&s1.label)));
    assert!(after.iter().any(|entry| entry.message.contains(&s2.label)));
    cleanup(&[&a, &remote, &b]);
}

#[test]
fn continue_update_returns_stash_restore_conflict_after_merge_conflict() {
    let base2 = init_repo("mt-stash2");
    let remote2 = bare_remote("mt-stash2-remote");
    git(
        &base2,
        &["remote", "add", "origin", remote2.to_str().unwrap()],
    );
    write(&base2, "f.txt", "a\nb\nc\n");
    write(&base2, "g.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
    commit_all(&base2, "init");
    git(&base2, &["push", "-qu", "origin", "main"]);
    let other2 = clone(&remote2, "mt-stash2-other");
    write(&other2, "f.txt", "a\nREMOTE\nc\n");
    write(&other2, "g.txt", "1\n2\n3\n4\n5\n6\n7\n8\nREMOTE9\n10\n");
    commit_all(&other2, "remote-fg");
    git(&other2, &["push", "-q", "origin", "main"]);
    write(&base2, "f.txt", "a\nLOCAL\nc\n");
    commit_all(&base2, "local-f");
    // 本地未提交修改 g.txt 第 9 行(与 remote 同行),merge 阶段只有 f.txt 冲突。
    write(&base2, "g.txt", "1\n2\n3\n4\n5\n6\n7\n8\nDIRTY9\n10\n");

    let repo = Repo::open(&base2).unwrap();
    let o = repo
        .execute_update(&UpdateOptions::default(), &CancelToken::default())
        .unwrap();
    let (files, autostash) = match o {
        UpdateOutcome::Conflicted { files, autostash } => (files, autostash),
        x => panic!("预期 merge 冲突,实际 {x:?}"),
    };
    assert_eq!(files, vec![PathBuf::from("f.txt")]);
    assert!(autostash.is_some());

    repo.resolve_take_side(Path::new("f.txt"), Side::Theirs)
        .unwrap();
    let next = repo.continue_update(autostash, false).unwrap();
    match next {
        UpdateOutcome::StashRestoreConflict { files } => {
            assert_eq!(files, vec![PathBuf::from("g.txt")]);
        }
        x => panic!("预期 StashRestoreConflict([g.txt]),实际 {x:?}"),
    }
    let st = repo.conflict_state().unwrap();
    assert_eq!(st.kind, IntegrationKind::None);
    assert_eq!(st.files.len(), 1);
    assert_eq!(st.files[0].path, PathBuf::from("g.txt"));
    cleanup(&[&base2, &remote2, &other2]);
}

#[test]
fn modify_delete_missing_workdir_keep_errors_and_delete_modify_remove_succeeds() {
    let a = setup_conflict_kinds("md-missing");
    let repo = Repo::open(&a).unwrap();

    // UD 工作区文件被外部删除后 resolve_keep 应报错而非静默按删除提交。
    std::fs::remove_file(a.join("moddel.txt")).unwrap();
    assert!(
        repo.resolve_keep(Path::new("moddel.txt")).is_err(),
        "工作区缺失时 resolve_keep 应拒绝"
    );

    // DU 工作区已被外部删除,resolve_remove 仍应成功清除冲突 stage。
    let _ = std::fs::remove_file(a.join("delmod.txt"));
    repo.resolve_remove(Path::new("delmod.txt")).unwrap();
    let remaining = gitcore::conflicted_files(&repo).unwrap();
    assert!(!remaining.contains(&PathBuf::from("delmod.txt")));
    cleanup(&[&a]);
}

#[test]
fn resolve_file_creates_missing_parent_dirs() {
    let a = init_repo("deep-dir");
    std::fs::create_dir_all(a.join("deep/a/b")).unwrap();
    write(&a, "deep/a/b/f.txt", "1\n2\n3\n");
    commit_all(&a, "base");
    git(&a, &["checkout", "-qb", "feature"]);
    write(&a, "deep/a/b/f.txt", "1\nT\n3\n");
    commit_all(&a, "theirs");
    git(&a, &["checkout", "-q", "main"]);
    write(&a, "deep/a/b/f.txt", "1\nO\n3\n");
    commit_all(&a, "ours");
    assert!(!git_try(&a, &["merge", "feature"]));

    std::fs::remove_dir_all(a.join("deep")).unwrap();
    let repo = Repo::open(&a).unwrap();
    repo.resolve_file(Path::new("deep/a/b/f.txt"), "resolved\n")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(a.join("deep/a/b/f.txt")).unwrap(),
        "resolved\n"
    );
    assert!(matches!(
        repo.continue_update(None, false).unwrap(),
        UpdateOutcome::Resolved
    ));
    cleanup(&[&a]);
}

// ========== 拓扑图引用装饰 / 合并提交标记 / 分支合并精确结果 ==========

#[test]
fn log_topology_exposes_refs_and_is_merge() {
    let dir = init_repo("topo-refs");
    write(&dir, "a.txt", "base");
    commit_all(&dir, "base");
    git(&dir, &["tag", "v1"]);

    git(&dir, &["checkout", "-qb", "feat/x"]);
    write(&dir, "b.txt", "feature");
    commit_all(&dir, "feat1");

    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "c.txt", "main");
    commit_all(&dir, "main1");
    git(&dir, &["merge", "--no-ff", "feat/x", "-m", "merge feat"]);
    git(&dir, &["tag", "v2"]);
    git(&dir, &["branch", "alias"]);

    let repo = Repo::open(&dir).unwrap();
    let log = repo
        .log_topology(&gitcore::LogOptions {
            max_count: 50,
            ..Default::default()
        })
        .unwrap();
    let by_msg = |msg: &str| {
        log.commits
            .iter()
            .find(|c| c.entry.message == msg)
            .unwrap_or_else(|| panic!("缺少提交 {msg}"))
    };
    let merge = by_msg("merge feat");
    assert!(merge.is_merge, "合并提交应标记 is_merge");
    assert!(merge.refs.contains(&gitcore::CommitRef {
        name: "main".into(),
        kind: gitcore::CommitRefKind::Head,
    }));
    assert!(merge.refs.contains(&gitcore::CommitRef {
        name: "alias".into(),
        kind: gitcore::CommitRefKind::Local,
    }));
    assert!(merge.refs.contains(&gitcore::CommitRef {
        name: "v2".into(),
        kind: gitcore::CommitRefKind::Tag,
    }));

    let feat = by_msg("feat1");
    assert!(!feat.is_merge);
    assert!(feat.refs.contains(&gitcore::CommitRef {
        name: "feat/x".into(),
        kind: gitcore::CommitRefKind::Local,
    }));

    let base = by_msg("base");
    assert!(!base.is_merge);
    assert!(base.refs.contains(&gitcore::CommitRef {
        name: "v1".into(),
        kind: gitcore::CommitRefKind::Tag,
    }));

    cleanup(&[&dir]);
}

#[test]
fn log_merged_exposes_anchor_repo_path_refs_and_is_merge() {
    let main = init_repo("merged-refs-main");
    write(&main, "a.txt", "base");
    commit_all(&main, "base");
    git(&main, &["tag", "v1"]);

    git(&main, &["checkout", "-qb", "feature"]);
    write(&main, "b.txt", "feature");
    commit_all(&main, "feature");
    git(&main, &["checkout", "-q", "main"]);
    write(&main, "c.txt", "main");
    commit_all(&main, "main1");
    git(
        &main,
        &["merge", "--no-ff", "feature", "-m", "merge feature"],
    );
    git(&main, &["tag", "v2"]);
    git(&main, &["branch", "alias"]);

    let sub = init_repo("merged-refs-sub");
    write(&sub, "s.txt", "sub");
    commit_all(&sub, "sub1");
    let sub_url = sub.to_string_lossy().to_string();
    git(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &sub_url,
            "sub",
        ],
    );
    commit_all(&main, "add sub");

    let repo = Repo::open(&main).unwrap();
    let full = repo
        .log_merged(&gitcore::LogOptions {
            max_count: 100,
            ..Default::default()
        })
        .unwrap();
    assert!(full.anchor_repo_path.is_none(), "首页无 anchor_repo_path");
    assert!(full.entries.len() > 1);
    let merge = full
        .entries
        .iter()
        .find(|e| e.entry.message == "merge feature")
        .unwrap();
    assert!(merge.is_merge);
    assert!(merge.refs.contains(&gitcore::CommitRef {
        name: "alias".into(),
        kind: gitcore::CommitRefKind::Local,
    }));
    assert!(merge.refs.contains(&gitcore::CommitRef {
        name: "v2".into(),
        kind: gitcore::CommitRefKind::Tag,
    }));

    let page = repo
        .log_merged(&gitcore::LogOptions {
            max_count: 100,
            skip: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        page.anchor_repo_path.as_deref(),
        Some(full.entries[0].repo_path.as_str())
    );

    cleanup(&[&main, &sub]);
}

#[test]
fn merge_branch_with_mode_reports_exact_outcomes() {
    // AlreadyUpToDate:脏工作区也应恢复改动且不残留 stash。
    let a = init_repo("mb-mode-utd");
    write(&a, "a.txt", "base");
    commit_all(&a, "base");
    git(&a, &["checkout", "-qb", "feature"]);
    let repo = Repo::open(&a).unwrap();
    write(&a, "a.txt", "dirty");
    let out = repo
        .merge_branch_with_mode("feature", &UpdateOptions::default(), false)
        .unwrap();
    assert!(
        matches!(out, UpdateOutcome::AlreadyUpToDate),
        "实际 {out:?}"
    );
    assert_eq!(std::fs::read_to_string(a.join("a.txt")).unwrap(), "dirty");
    assert!(repo.stashes().unwrap().is_empty(), "不应残留 autostash");
    cleanup(&[&a]);

    // FastForwarded:线性领先直接快进。
    let b = init_repo("mb-mode-ff");
    write(&b, "a.txt", "base");
    commit_all(&b, "base");
    git(&b, &["checkout", "-qb", "feature"]);
    write(&b, "b.txt", "feature");
    commit_all(&b, "feature");
    git(&b, &["checkout", "-q", "main"]);
    let repo = Repo::open(&b).unwrap();
    let out = repo
        .merge_branch_with_mode("feature", &UpdateOptions::default(), false)
        .unwrap();
    assert!(
        matches!(out, UpdateOutcome::FastForwarded { commits: 1 }),
        "实际 {out:?}"
    );
    assert_eq!(
        head_sha(&b),
        git_out(&b, &["rev-parse", "refs/heads/feature"])
    );
    cleanup(&[&b]);

    // Integrated:分叉历史产生合并提交。
    let c = init_repo("mb-mode-merge");
    write(&c, "a.txt", "base");
    commit_all(&c, "base");
    git(&c, &["checkout", "-qb", "feature"]);
    write(&c, "b.txt", "feature");
    commit_all(&c, "feature");
    git(&c, &["checkout", "-q", "main"]);
    write(&c, "c.txt", "main");
    commit_all(&c, "main");
    let repo = Repo::open(&c).unwrap();
    let out = repo
        .merge_branch_with_mode("feature", &UpdateOptions::default(), false)
        .unwrap();
    assert!(
        matches!(
            out,
            UpdateOutcome::Integrated {
                commits: 2,
                strategy: IntegrationStrategy::Merge,
            }
        ),
        "实际 {out:?}"
    );
    assert_eq!(
        git_out(&c, &["rev-list", "--parents", "-n", "1", "HEAD"])
            .split_whitespace()
            .count(),
        3,
        "合并提交应有两个 parent"
    );
    cleanup(&[&c]);

    // no_ff=true:本可快进也强制生成合并提交(两个 parent)。
    let d = init_repo("mb-mode-noff");
    write(&d, "a.txt", "base");
    commit_all(&d, "base");
    git(&d, &["checkout", "-qb", "feature"]);
    write(&d, "b.txt", "feature");
    commit_all(&d, "feature");
    git(&d, &["checkout", "-q", "main"]);
    let repo = Repo::open(&d).unwrap();
    let out = repo
        .merge_branch_with_mode("feature", &UpdateOptions::default(), true)
        .unwrap();
    assert!(
        matches!(
            out,
            UpdateOutcome::Integrated {
                commits: 2,
                strategy: IntegrationStrategy::Merge,
            }
        ),
        "实际 {out:?}"
    );
    assert_eq!(
        git_out(&d, &["rev-list", "--parents", "-n", "1", "HEAD"])
            .split_whitespace()
            .count(),
        3,
        "no_ff 应强制生成两个 parent 的合并提交"
    );
    cleanup(&[&d]);
}

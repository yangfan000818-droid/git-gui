//! GitSail CLI (`gs`) 端到端集成测试。
//! 所有测试均在独立临时目录中运行,并通过 GITSAIL_SETTINGS_PATH 隔离宿主机设置。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn unique_dir(tag: &str) -> PathBuf {
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!("gitsail-cli-{tag}-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct GsResult {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl GsResult {
    fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

fn run_gs(cwd: &Path, args: &[&str], settings_path: &Path) -> GsResult {
    let out: Output = Command::new(env!("CARGO_BIN_EXE_gs"))
        .args(args)
        .current_dir(cwd)
        .env("GITSAIL_SETTINGS_PATH", settings_path)
        .env("NO_COLOR", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .output()
        .expect("failed to execute gs binary");
    GsResult {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
        .env("GIT_CONFIG_VALUE_0", "always")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed in {:?}\nstdout: {}\nstderr: {}",
        args,
        dir,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?} failed", args);
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_file(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", msg]);
}

fn setup_bare(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "--bare", "-q", "-b", "main"]);
}

fn clone_repo(remote: &Path, dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["clone", "-q", remote.to_str().unwrap(), "."]);
    configure_identity(dir);
}

fn configure_identity(dir: &Path) {
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["config", "user.name", "tester"]);
}

fn init_with_initial_commit(remote: &Path, local: &Path, file: &str, content: &str) {
    setup_bare(remote);
    clone_repo(remote, local);
    write_file(local, file, content);
    commit_all(local, "init");
    git(local, &["push", "-q", "-u", "origin", "main"]);
}

#[test]
fn update_fast_forward_with_autostash_and_rebase() {
    let base = unique_dir("update-ff-rebase");
    let settings = base.join("missing-settings.json");
    let remote = base.join("remote.git");
    let a = base.join("a");
    let b = base.join("b");
    init_with_initial_commit(&remote, &a, "a.txt", "v1\n");
    clone_repo(&remote, &b);

    // 远端前进一笔(改 a.txt),本地 b 脏改 b.txt(不冲突)
    write_file(&a, "a.txt", "v2\n");
    commit_all(&a, "remote v2");
    git(&a, &["push", "-q"]);
    write_file(&b, "b.txt", "dirty local\n");

    let res = run_gs(&b, &["update"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(fs::read_to_string(b.join("a.txt")).unwrap(), "v2\n");
    assert_eq!(
        fs::read_to_string(b.join("b.txt")).unwrap(),
        "dirty local\n"
    );

    // 制造分叉: 测试 --rebase 整合
    git(&b, &["checkout", "--", "."]);
    let _ = fs::remove_file(b.join("b.txt"));
    write_file(&a, "remote_only.txt", "r\n");
    commit_all(&a, "remote commit");
    git(&a, &["push", "-q"]);
    write_file(&b, "local_only.txt", "l\n");
    commit_all(&b, "local commit");

    let res = run_gs(&b, &["update", "--rebase"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    // rebase 后 HEAD 只有一个父提交(线性历史)
    let parents = git_out(&b, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "expected linear rebase history: {parents}"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn update_conflict_continue_and_abort_lifecycle() {
    let base = unique_dir("update-conflict");
    let settings = base.join("missing-settings.json");
    let remote = base.join("remote.git");
    let a = base.join("a");
    let b = base.join("b");
    init_with_initial_commit(&remote, &a, "shared.txt", "base\n");
    clone_repo(&remote, &b);

    // 制造合并冲突 + 脏工作区(验证 autostash 在 continue/abort 中都能保留还原)
    write_file(&a, "shared.txt", "remote line\n");
    commit_all(&a, "remote change");
    git(&a, &["push", "-q"]);

    write_file(&b, "shared.txt", "local line\n");
    commit_all(&b, "local change");
    let before_head = git_out(&b, &["rev-parse", "HEAD"]);
    write_file(&b, "wip.txt", "keep me\n");

    // 1) update 冲突 -> 退出码 2
    let res = run_gs(&b, &["update"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());
    assert!(res.combined().contains("gs continue"), "{}", res.combined());

    // 2) abort -> 退出码 0, 回到更新前 HEAD 且 wip.txt 还原
    let res = run_gs(&b, &["abort"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(git_out(&b, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(fs::read_to_string(b.join("wip.txt")).unwrap(), "keep me\n");

    // 3) 再次触发冲突 -> 手工解决并 git add -> continue -> 退出码 0
    let res = run_gs(&b, &["update"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());
    write_file(&b, "shared.txt", "merged line\n");
    git(&b, &["add", "shared.txt"]);

    let res = run_gs(&b, &["continue"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        fs::read_to_string(b.join("shared.txt")).unwrap(),
        "merged line\n"
    );
    assert_eq!(fs::read_to_string(b.join("wip.txt")).unwrap(), "keep me\n");
    assert_ne!(git_out(&b, &["rev-parse", "HEAD"]), before_head);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn update_stash_restore_conflict_continue_and_abort() {
    let base = unique_dir("stash-conflict");
    let settings = base.join("missing-settings.json");
    let remote = base.join("remote.git");
    let a = base.join("a");
    let b = base.join("b");
    init_with_initial_commit(&remote, &a, "f.txt", "line1\n");
    clone_repo(&remote, &b);

    write_file(&a, "f.txt", "remote1\n");
    commit_all(&a, "remote edit");
    git(&a, &["push", "-q"]);
    write_file(&b, "f.txt", "dirty1\n");

    // 触发 stash 还原冲突 -> 退出码 2
    let res = run_gs(&b, &["update"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());

    // 未解决时 continue 仍返回 2
    let res = run_gs(&b, &["continue"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());

    // abort: 重置工作区到整合后状态并保留 stash
    let res = run_gs(&b, &["abort"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "remote1\n");
    let stashes = git_out(&b, &["stash", "list"]);
    assert!(
        stashes.contains("gitcore-autostash:"),
        "stash should be preserved after abort: {stashes}"
    );

    // 再次制造 stash 还原冲突 -> 手工解决并 git add -> continue 清理 autostash 并保留改动
    write_file(&a, "f.txt", "remote2\n");
    commit_all(&a, "remote edit 2");
    git(&a, &["push", "-q"]);
    write_file(&b, "f.txt", "dirty2\n");

    let res = run_gs(&b, &["update"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());
    write_file(&b, "f.txt", "resolved2\n");
    git(&b, &["add", "f.txt"]);
    let res = run_gs(&b, &["continue"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(fs::read_to_string(b.join("f.txt")).unwrap(), "resolved2\n");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn update_all_single_with_submodules_and_multi_workspace() {
    let base = unique_dir("update-all");
    let settings = base.join("missing-settings.json");

    // 单仓 + 3 个子模块: sub-branch(有 upstream)、sub-noup(无 upstream)、sub-uninit(未初始化)
    let sub1_remote = base.join("sub1.git");
    let sub1_seed = base.join("sub1-seed");
    init_with_initial_commit(&sub1_remote, &sub1_seed, "s1.txt", "s1-v1\n");

    let sub2_remote = base.join("sub2.git");
    let sub2_seed = base.join("sub2-seed");
    init_with_initial_commit(&sub2_remote, &sub2_seed, "s2.txt", "s2-v1\n");

    let sub3_remote = base.join("sub3.git");
    let sub3_seed = base.join("sub3-seed");
    init_with_initial_commit(&sub3_remote, &sub3_seed, "s3.txt", "s3-v1\n");

    let main_remote = base.join("main.git");
    let main_seed = base.join("main-seed");
    setup_bare(&main_remote);
    clone_repo(&main_remote, &main_seed);
    git(
        &main_seed,
        &[
            "submodule",
            "add",
            "-q",
            sub1_remote.to_str().unwrap(),
            "sub-branch",
        ],
    );
    git(
        &main_seed,
        &[
            "submodule",
            "add",
            "-q",
            sub2_remote.to_str().unwrap(),
            "sub-noup",
        ],
    );
    git(
        &main_seed,
        &[
            "submodule",
            "add",
            "-q",
            sub3_remote.to_str().unwrap(),
            "sub-uninit",
        ],
    );
    commit_all(&main_seed, "add submodules");
    git(&main_seed, &["push", "-q", "-u", "origin", "main"]);

    let work = base.join("work");
    clone_repo(&main_remote, &work);
    git(
        &work,
        &["submodule", "update", "--init", "sub-branch", "sub-noup"],
    );
    // sub-branch 留在 main 分支跟踪 origin/main
    git(&work.join("sub-branch"), &["checkout", "-q", "main"]);
    // sub-noup 切到一个没有 upstream 的本地分支
    git(
        &work.join("sub-noup"),
        &["checkout", "-q", "-b", "local-only"],
    );

    // 远端推进主仓与 sub-branch
    write_file(&main_seed, "root.txt", "root-v2\n");
    commit_all(&main_seed, "root v2");
    git(&main_seed, &["push", "-q"]);
    write_file(&sub1_seed, "s1.txt", "s1-v2\n");
    commit_all(&sub1_seed, "s1 v2");
    git(&sub1_seed, &["push", "-q"]);

    let res = run_gs(&work, &["update-all"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        fs::read_to_string(work.join("root.txt")).unwrap(),
        "root-v2\n"
    );
    assert_eq!(
        fs::read_to_string(work.join("sub-branch/s1.txt")).unwrap(),
        "s1-v2\n"
    );
    assert_eq!(
        git_out(
            &work.join("sub-branch"),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        "main"
    );
    assert!(
        work.join("sub-uninit/.git").exists(),
        "uninitialized submodule should be initialized"
    );
    assert!(res.combined().contains("跳过"), "{}", res.combined());

    // 多仓工作区
    let ws = base.join("ws");
    let r1_remote = base.join("r1.git");
    let r1_seed = base.join("r1-seed");
    let r2_remote = base.join("r2.git");
    let r2_seed = base.join("r2-seed");
    init_with_initial_commit(&r1_remote, &r1_seed, "r1.txt", "1\n");
    init_with_initial_commit(&r2_remote, &r2_seed, "r2.txt", "1\n");
    clone_repo(&r1_remote, &ws.join("repo1"));
    clone_repo(&r2_remote, &ws.join("repo2"));

    write_file(&r1_seed, "r1.txt", "2\n");
    commit_all(&r1_seed, "r1 v2");
    git(&r1_seed, &["push", "-q"]);
    write_file(&r2_seed, "r2.txt", "2\n");
    commit_all(&r2_seed, "r2 v2");
    git(&r2_seed, &["push", "-q"]);

    let res = run_gs(&ws, &["update-all"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(fs::read_to_string(ws.join("repo1/r1.txt")).unwrap(), "2\n");
    assert_eq!(fs::read_to_string(ws.join("repo2/r2.txt")).unwrap(), "2\n");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn push_dry_run_auto_update_no_auto_update_and_force_with_lease() {
    let base = unique_dir("push-modes");
    let settings = base.join("missing-settings.json");
    let remote = base.join("remote.git");
    let a = base.join("a");
    let b = base.join("b");
    init_with_initial_commit(&remote, &a, "base.txt", "v1\n");
    clone_repo(&remote, &b);

    // 1) --dry-run 只预览不实际推送
    write_file(&b, "b1.txt", "1\n");
    commit_all(&b, "b commit 1");
    let before_remote = git_out(&remote, &["rev-parse", "main"]);
    let res = run_gs(&b, &["push", "--dry-run"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert!(res.combined().contains("b commit 1"), "{}", res.combined());
    assert_eq!(git_out(&remote, &["rev-parse", "main"]), before_remote);

    // 2) 直推成功
    let res = run_gs(&b, &["push"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        git_out(&remote, &["rev-parse", "main"]),
        git_out(&b, &["rev-parse", "HEAD"])
    );

    // 3) 远端领先: --no-auto-update 拒绝推送
    write_file(&a, "a_only.txt", "a\n");
    git(&a, &["pull", "-q"]);
    commit_all(&a, "a commit");
    git(&a, &["push", "-q"]);

    write_file(&b, "b_only.txt", "b\n");
    commit_all(&b, "b commit 2");

    let res = run_gs(&b, &["push", "--no-auto-update"], &settings);
    assert_eq!(res.code, Some(1), "{}", res.combined());

    // 4) 默认行为(silent_update=true): 自动更新后推送成功
    let res = run_gs(&b, &["push"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        git_out(&remote, &["rev-parse", "main"]),
        git_out(&b, &["rev-parse", "HEAD"])
    );

    // 5) --force-with-lease --yes: 先 fetch 到远端领先提交再 amend/重写历史后强推成功
    git(&b, &["commit", "--amend", "-qm", "b amended"]);
    let res = run_gs(&b, &["push", "--force-with-lease", "--yes"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        git_out(&remote, &["rev-parse", "main"]),
        git_out(&b, &["rev-parse", "HEAD"])
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn push_all_pushes_children_before_parent_and_handles_non_ff_and_conflict() {
    let base = unique_dir("push-all");
    let settings = base.join("missing-settings.json");

    // 1) 子模块与父仓同时有新提交且父仓更新了子模块指针 -> 必须先推子模块再推父仓
    let sub_remote = base.join("sub.git");
    let sub_seed = base.join("sub-seed");
    init_with_initial_commit(&sub_remote, &sub_seed, "s.txt", "v1\n");

    let main_remote = base.join("main.git");
    let main_seed = base.join("main-seed");
    setup_bare(&main_remote);
    clone_repo(&main_remote, &main_seed);
    git(
        &main_seed,
        &[
            "submodule",
            "add",
            "-q",
            sub_remote.to_str().unwrap(),
            "sub",
        ],
    );
    commit_all(&main_seed, "init main");
    git(&main_seed, &["push", "-q", "-u", "origin", "main"]);

    let work = base.join("work");
    clone_repo(&main_remote, &work);
    git(&work, &["submodule", "update", "--init"]);
    configure_identity(&work.join("sub"));
    git(&work.join("sub"), &["checkout", "-q", "main"]);

    write_file(&work.join("sub"), "s.txt", "v2\n");
    commit_all(&work.join("sub"), "sub v2");
    git(&work, &["add", "sub"]);
    git(&work, &["commit", "-qm", "bump sub"]);

    let res = run_gs(&work, &["push-all"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        git_out(&sub_remote, &["rev-parse", "main"]),
        git_out(&work.join("sub"), &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git_out(&main_remote, &["rev-parse", "main"]),
        git_out(&work, &["rev-parse", "HEAD"])
    );

    // 2) 多仓批量推送含远端领先 -> 自动更新后推送
    let ws = base.join("ws");
    let r1_remote = base.join("r1.git");
    let r1_seed = base.join("r1-seed");
    init_with_initial_commit(&r1_remote, &r1_seed, "shared.txt", "base\n");
    let r2_remote = base.join("r2.git");
    let r2_seed = base.join("r2-seed");
    init_with_initial_commit(&r2_remote, &r2_seed, "r2.txt", "v1\n");
    clone_repo(&r1_remote, &ws.join("r1"));
    clone_repo(&r2_remote, &ws.join("r2"));

    write_file(&r1_seed, "r1_remote.txt", "r\n");
    commit_all(&r1_seed, "r1 remote");
    git(&r1_seed, &["push", "-q"]);
    write_file(&ws.join("r1"), "r1_local.txt", "l\n");
    commit_all(&ws.join("r1"), "r1 local");
    write_file(&ws.join("r2"), "r2.txt", "v2\n");
    commit_all(&ws.join("r2"), "r2 local");

    let res = run_gs(&ws, &["push-all"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    assert_eq!(
        git_out(&r1_remote, &["rev-parse", "main"]),
        git_out(&ws.join("r1"), &["rev-parse", "HEAD"])
    );

    // 3) 多仓批量推送遇到冲突 -> 停止并返回退出码 2
    write_file(&r1_seed, "shared.txt", "remote conflict\n");
    git(&r1_seed, &["pull", "-q"]);
    commit_all(&r1_seed, "r1 remote conflict");
    git(&r1_seed, &["push", "-q"]);
    write_file(&ws.join("r1"), "shared.txt", "local conflict\n");
    commit_all(&ws.join("r1"), "r1 local conflict");

    let res = run_gs(&ws, &["push-all"], &settings);
    assert_eq!(res.code, Some(2), "{}", res.combined());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn multi_repo_rejects_single_commands_and_respects_settings_file() {
    let base = unique_dir("multi-settings");
    let ws = base.join("ws");
    let r1_remote = base.join("r1.git");
    let r1_seed = base.join("r1-seed");
    let r2_remote = base.join("r2.git");
    let r2_seed = base.join("r2-seed");
    init_with_initial_commit(&r1_remote, &r1_seed, "a.txt", "1\n");
    init_with_initial_commit(&r2_remote, &r2_seed, "b.txt", "1\n");
    clone_repo(&r1_remote, &ws.join("r1"));
    clone_repo(&r2_remote, &ws.join("r2"));

    let settings = base.join("settings.json");
    fs::write(
        &settings,
        r#"{"update_strategy":"Rebase","ignore_whitespace":true,"silent_update":false}"#,
    )
    .unwrap();

    // 多仓目录跑单仓 update/push -> 退出码 1 并提示改用批量命令
    let res = run_gs(&ws, &["update"], &settings);
    assert_eq!(res.code, Some(1), "{}", res.combined());
    assert!(res.combined().contains("update-all"), "{}", res.combined());

    let res = run_gs(&ws, &["push"], &settings);
    assert_eq!(res.code, Some(1), "{}", res.combined());
    assert!(res.combined().contains("push-all"), "{}", res.combined());

    // settings.json 设置 silent_update=false: 非交互终端下 gs push 不自动更新
    write_file(&r1_seed, "remote.txt", "r\n");
    commit_all(&r1_seed, "remote");
    git(&r1_seed, &["push", "-q"]);
    write_file(&ws.join("r1"), "local.txt", "l\n");
    commit_all(&ws.join("r1"), "local");

    let res = run_gs(&ws.join("r1"), &["push"], &settings);
    assert_eq!(res.code, Some(1), "{}", res.combined());

    // 显式 --auto-update 覆盖 settings.json, 且采用 settings 中的 Rebase 策略
    let res = run_gs(&ws.join("r1"), &["push", "--auto-update"], &settings);
    assert_eq!(res.code, Some(0), "{}", res.combined());
    let parents = git_out(
        &ws.join("r1"),
        &["rev-list", "--parents", "-n", "1", "HEAD"],
    );
    assert_eq!(
        parents.split_whitespace().count(),
        2,
        "expected rebase strategy from settings.json: {parents}"
    );

    let _ = fs::remove_dir_all(&base);
}

use anyhow::{ensure, Result};
use git_cage::{
    git::{self, run_git, worktree},
    sandbox::{detect_host_tier, SandboxTier},
};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const CAGE: &str = env!("CARGO_BIN_EXE_cage");

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage sandbox {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        run_git(&repo.0, &["init", "-q"])?;
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "Cage Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            run_git(&repo.0, &["config", key, value])?;
        }
        run_git(&repo.0, &["commit", "--allow-empty", "-m", "initial"])?;
        Ok(repo)
    }

    fn run(&self, id: &str, disabled: bool, args: &[&str]) -> Result<Output> {
        let mut cage = Command::new(CAGE);
        cage.current_dir(&self.0)
            .env("CAGE_TEST_ESCAPE", self.0.join("escape.txt"))
            .env(
                "CAGE_TEST_ALLOWED",
                self.0.join("allowed_when_disabled.txt"),
            )
            .args(["run", "--wait", "--name", id]);
        if disabled {
            cage.arg("--no-sandbox");
        }
        Ok(cage.arg("--").args(args).output()?)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn explicit_disable_allows_main_checkout_write() -> Result<()> {
    let repo = TempRepo::new()?;
    #[cfg(unix)]
    let args = ["sh", "-c", r#"touch "$CAGE_TEST_ALLOWED""#];
    #[cfg(windows)]
    let args = [
        "powershell",
        "-NoProfile",
        "-Command",
        "New-Item -ItemType File -Path $env:CAGE_TEST_ALLOWED -Force | Out-Null",
    ];
    let output = repo.run("nosandbox", true, &args)?;
    ensure!(output.status.success(), "{output:?}");
    assert!(repo.0.join("allowed_when_disabled.txt").is_file());
    Ok(())
}

#[test]
fn worktree_commit_and_host_tier() -> Result<()> {
    let repo = TempRepo::new()?;
    let tier = detect_host_tier();
    let doctor = Command::new(CAGE)
        .current_dir(&repo.0)
        .arg("doctor")
        .output()?;
    ensure!(doctor.status.success(), "{doctor:?}");
    let text = String::from_utf8(doctor.stdout)?;
    assert!(text.contains(&tier.to_string()) && !text.contains("platform estimate"));
    if tier == SandboxTier::ProcessTreeOnly {
        eprintln!("Filesystem isolation unavailable, checking process-tree fallback");
    }
    #[cfg(unix)]
    let args = [
        "sh",
        "-c",
        r#"echo ok > inside.txt && git add inside.txt && git commit -m "sandbox commit""#,
    ];
    #[cfg(windows)]
    let args = [
        "powershell",
        "-NoProfile",
        "-Command",
        "Set-Content -Path inside.txt -Value ok; git add inside.txt; git commit -m 'sandbox commit'; exit $LASTEXITCODE",
    ];
    let output = repo.run("git-ok", false, &args)?;
    ensure!(output.status.success(), "{output:?}");
    let ctx = git::discover(&repo.0)?;
    let task = worktree::load_metadata(&ctx, "git-ok")?.unwrap();
    assert!(task.path.join("inside.txt").is_file());
    let log = run_git(&repo.0, &["log", "-1", "--oneline", "cage/git-ok/work"])?;
    assert!(log.contains("sandbox commit"), "{log}");
    assert!(!ctx.cage_dir.join("tmp").join("git-ok").exists());
    Ok(())
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn main_checkout_write_matches_host_tier() -> Result<()> {
        let repo = TempRepo::new()?;
        let output = repo.run(
            "escape-test",
            false,
            &["sh", "-c", r#"echo started && touch "$CAGE_TEST_ESCAPE""#],
        )?;
        let allowed = detect_host_tier() == SandboxTier::ProcessTreeOnly;
        assert_eq!(output.status.success(), allowed, "{output:?}");
        assert_eq!(repo.0.join("escape.txt").exists(), allowed);
        // A failure before starting the task must not count as enforcement.
        ensure!(
            String::from_utf8_lossy(&output.stdout).contains("started"),
            "{output:?}"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn policy(repo: &TempRepo, id: &str) -> Result<git_cage::sandbox::SandboxPolicy> {
        let ctx = git::discover(&repo.0)?;
        let worktree_path = worktree::create_worktree(&ctx, id, None)?;
        let tmp_dir = ctx.cage_dir.join("tmp").join(id);
        fs::create_dir_all(&tmp_dir)?;
        Ok(git_cage::sandbox::SandboxPolicy {
            worktree_path,
            repo_root: ctx.repo_root,
            git_common_dir: ctx.git_common_dir,
            worktree_id: id.into(),
            task_id: id.into(),
            tmp_dir: Some(tmp_dir),
            extra_rw_paths: vec![],
            disabled: false,
        })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn landlock_allows_cage_commits_but_denies_main_and_tags() -> Result<()> {
        use git_cage::{
            adapter::CommandSpec,
            sandbox::{linux::LinuxSandboxDriver, prepare_sandbox_paths, SandboxDriver},
        };

        if detect_host_tier() != SandboxTier::OsFilesystem {
            eprintln!("Landlock unavailable, skipping Git namespace checks");
            return Ok(());
        }
        let repo = TempRepo::new()?;
        run_git(&repo.0, &["branch", "-M", "main"])?;
        let original = run_git(&repo.0, &["rev-parse", "main"])?;
        let policy = policy(&repo, "namespace")?;
        prepare_sandbox_paths(&policy, &[])?;
        let driver = LinuxSandboxDriver::with_trampoline_exe(CAGE);
        let run = |args: &[&str]| -> Result<Output> {
            let git = CommandSpec {
                program: "git".into(),
                args: args.iter().map(|arg| (*arg).into()).collect(),
                extra_env: vec![],
                rw_config_dirs: vec![],
            };
            let wrapped = driver.wrap_command(&git, &policy)?;
            Ok(Command::new(wrapped.program)
                .current_dir(&policy.worktree_path)
                .env("LC_ALL", "C")
                .args(wrapped.args)
                .output()?)
        };
        let commit = run(&["commit", "--allow-empty", "-m", "allowed"])?;
        ensure!(commit.status.success(), "{commit:?}");
        assert_ne!(
            run_git(&repo.0, &["rev-parse", "cage/namespace/work"])?,
            original
        );
        for args in [
            &["update-ref", "refs/heads/main", "HEAD"][..],
            &["tag", "should-fail"],
        ] {
            let denied = run(args)?;
            ensure!(!denied.status.success(), "{args:?} unexpectedly succeeded");
            ensure!(
                String::from_utf8_lossy(&denied.stderr).contains("Permission denied"),
                "{denied:?}"
            );
        }
        assert_eq!(run_git(&repo.0, &["rev-parse", "main"])?, original);
        assert!(run_git(&repo.0, &["tag", "--list", "should-fail"])?.is_empty());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn landlock_isolates_per_task_refs_git_internals_and_private_tmp() -> Result<()> {
        use git_cage::{
            adapter::CommandSpec,
            sandbox::{linux::LinuxSandboxDriver, prepare_sandbox_paths, SandboxDriver},
        };

        if detect_host_tier() != SandboxTier::OsFilesystem {
            eprintln!("Landlock unavailable, skipping per-task isolation checks");
            return Ok(());
        }
        let repo = TempRepo::new()?;
        run_git(&repo.0, &["branch", "-M", "main"])?;
        let main_head = run_git(&repo.0, &["rev-parse", "main"])?;
        let alpha = policy(&repo, "alpha")?;
        let beta = policy(&repo, "beta")?;
        let beta_head = run_git(&repo.0, &["rev-parse", "cage/beta/work"])?;
        prepare_sandbox_paths(&alpha, &[])?;
        prepare_sandbox_paths(&beta, &[])?;
        let driver = LinuxSandboxDriver::with_trampoline_exe(CAGE);
        let run = |program: &str, args: &[&str]| -> Result<Output> {
            let spec = CommandSpec {
                program: program.into(),
                args: args.iter().map(|arg| (*arg).into()).collect(),
                extra_env: vec![],
                rw_config_dirs: vec![],
            };
            let wrapped = driver.wrap_command(&spec, &alpha)?;
            Ok(Command::new(wrapped.program)
                .current_dir(&alpha.worktree_path)
                .env("LC_ALL", "C")
                .args(wrapped.args)
                .output()?)
        };

        let commit = run("git", &["commit", "--allow-empty", "-m", "allowed"])?;
        ensure!(commit.status.success(), "{commit:?}");
        assert_ne!(
            run_git(&repo.0, &["rev-parse", "cage/alpha/work"])?,
            main_head
        );

        for args in [
            &["update-ref", "refs/heads/cage/beta/work", "HEAD"][..],
            &["update-ref", "refs/heads/main", "HEAD"],
            &["tag", "should-fail"],
        ] {
            let denied = run("git", args)?;
            ensure!(!denied.status.success(), "{args:?} unexpectedly succeeded");
            ensure!(
                String::from_utf8_lossy(&denied.stderr).contains("Permission denied"),
                "{denied:?}"
            );
        }
        assert_eq!(
            run_git(&repo.0, &["rev-parse", "cage/beta/work"])?,
            beta_head
        );
        assert_eq!(run_git(&repo.0, &["rev-parse", "main"])?, main_head);
        assert!(run_git(&repo.0, &["tag", "--list", "should-fail"])?.is_empty());

        let git = &alpha.git_common_dir;
        for target in [
            git.join("hooks").join("pre-commit"),
            git.join("config"),
            git.join("HEAD"),
            git.join("packed-refs"),
        ] {
            let denied = run(
                "sh",
                &[
                    "-c",
                    r#"echo nope >> "$1""#,
                    "test",
                    &target.to_string_lossy(),
                ],
            )?;
            ensure!(
                !denied.status.success(),
                "{} was unexpectedly writable: {denied:?}",
                target.display()
            );
            ensure!(
                String::from_utf8_lossy(&denied.stderr).contains("Permission denied"),
                "{denied:?}"
            );
        }

        let tmp_escape = PathBuf::from(format!("/tmp/cage-escape-{}", std::process::id()));
        let _ = fs::remove_file(&tmp_escape);
        let denied = run("touch", &[&tmp_escape.to_string_lossy()])?;
        ensure!(!denied.status.success(), "{denied:?}");
        ensure!(
            String::from_utf8_lossy(&denied.stderr).contains("Permission denied"),
            "{denied:?}"
        );
        assert!(!tmp_escape.exists());

        let ok = run("sh", &["-c", r#"echo ok > "$TMPDIR/ok.txt""#])?;
        ensure!(ok.status.success(), "{ok:?}");
        let private_tmp = alpha.tmp_dir.as_ref().unwrap();
        assert_eq!(fs::read_to_string(private_tmp.join("ok.txt"))?, "ok\n");
        Ok(())
    }

    #[test]
    fn verify_is_sandboxed_by_default_and_unsafe_verify_overrides() -> Result<()> {
        let repo = TempRepo::new()?;
        let escape = repo.0.join("escape.txt");
        let run_verify = |name: &str, unsafe_verify: bool| -> Result<Output> {
            let mut cmd = Command::new(CAGE);
            cmd.current_dir(&repo.0)
                .env("CAGE_TEST_ESCAPE", &escape)
                .args([
                    "run",
                    "--wait",
                    "--name",
                    name,
                    "--verify",
                    r#"touch "$CAGE_TEST_ESCAPE""#,
                ]);
            if unsafe_verify {
                cmd.arg("--unsafe-verify");
            }
            Ok(cmd.args(["--", "sh", "-c", "echo ok"]).output()?)
        };
        let default_out = run_verify("vfence", false)?;
        let ctx = git::discover(&repo.0)?;
        assert!(!ctx.cage_dir.join("tmp").join("vfence").exists());
        if detect_host_tier() == SandboxTier::OsFilesystem {
            assert!(!default_out.status.success(), "{default_out:?}");
            assert!(!escape.exists());
            let stderr = String::from_utf8_lossy(&default_out.stderr);
            assert!(
                stderr.contains("--unsafe-verify") && stderr.contains("extra_rw_paths"),
                "{stderr}"
            );
        } else {
            ensure!(default_out.status.success(), "{default_out:?}");
            assert!(escape.exists());
            fs::remove_file(&escape)?;
        }
        let unsafe_out = run_verify("vfence-unsafe", true)?;
        ensure!(unsafe_out.status.success(), "{unsafe_out:?}");
        assert!(escape.exists());
        assert!(!ctx.cage_dir.join("tmp").join("vfence-unsafe").exists());
        Ok(())
    }

    #[test]
    fn tmp_dir_is_cleaned_up_by_clean_and_accept() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let clean_tree = worktree::create_worktree(&ctx, "toclean", None)?;
        let clean_tmp = ctx.cage_dir.join("tmp").join("toclean");
        fs::create_dir_all(&clean_tmp)?;
        fs::write(clean_tmp.join("leftover"), "data")?;
        let cleaned = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(["clean", "--id", "toclean", "--force"])
            .output()?;
        ensure!(cleaned.status.success(), "{cleaned:?}");
        assert!(!clean_tree.exists() && !clean_tmp.exists());

        let accept_tree = worktree::create_worktree(&ctx, "toaccept", None)?;
        fs::write(accept_tree.join("note.txt"), "hi")?;
        let accept_tmp = ctx.cage_dir.join("tmp").join("toaccept");
        fs::create_dir_all(&accept_tmp)?;
        fs::write(accept_tmp.join("leftover"), "data")?;
        let accepted = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(["accept", "toaccept"])
            .output()?;
        ensure!(accepted.status.success(), "{accepted:?}");
        assert!(!accept_tree.exists() && !accept_tmp.exists());
        Ok(())
    }

    #[test]
    fn run_requires_explicit_approval_without_sandbox() -> Result<()> {
        for unsafe_approval in [false, true] {
            let repo = TempRepo::new()?;
            fs::write(
                repo.0.join(".cage.toml"),
                r#"
[adapters.local]
program = "sh"
args = ["-c", 'echo "$@" > received', "local"]
auto_approve_args = ["--yes"]
"#,
            )?;
            let mut command = Command::new(CAGE);
            command.current_dir(&repo.0).args([
                "run",
                "--wait",
                "--no-sandbox",
                "--prompt",
                "hello",
                "--agent",
                "local",
            ]);
            if unsafe_approval {
                command.arg("--unsafe-auto-approve");
            }
            let output = command.output()?;
            if !unsafe_approval {
                assert!(!output.status.success(), "{output:?}");
                let error = String::from_utf8(output.stderr)?;
                assert!(
                    error.contains("--unsafe-auto-approve")
                        && error.contains("allow_unsafe_auto_approve"),
                    "{error}"
                );
                assert!(!repo.0.join(".cage").exists());
                continue;
            }
            ensure!(output.status.success(), "{output:?}");
            let warning = String::from_utf8(output.stderr)?;
            assert!(warning.contains(
                "auto-approval without OS filesystem sandboxing (sandbox tier: Disabled)"
            ));
            let tasks = worktree::list_metadata(&git::discover(&repo.0)?)?;
            let received = fs::read_to_string(tasks[0].path.join("received"))?;
            assert_eq!(received.trim(), "--yes hello");
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trampoline_enforces_file_grants_and_supports_git() -> Result<()> {
        use git_cage::sandbox::SandboxPolicy;
        if detect_host_tier() != SandboxTier::OsFilesystem {
            eprintln!("Landlock unavailable, skipping direct filesystem checks");
            return Ok(());
        }
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo, "direct")?;
        let file = repo.0.join("permitted file");
        fs::write(&file, "")?;
        let home = repo.0.join("home");
        fs::create_dir(&home)?;
        policy.extra_rw_paths = vec![file.clone(), repo.0.join("absent"), home.clone()];
        let run = |policy: &SandboxPolicy, script: &str| -> Result<Output> {
            Ok(Command::new(CAGE)
                .current_dir(&policy.worktree_path)
                .env("HOME", &home)
                .args(["__sandbox-exec", "--policy-json"])
                .arg(serde_json::to_string(policy)?)
                .args(["--", "sh", "-c", script, "test"])
                .arg(repo.0.join("escape.txt"))
                .arg(&file)
                .output()?)
        };
        let denied = run(&policy, r#"touch "$1""#)?;
        ensure!(!denied.status.success(), "{denied:?}");
        assert!(!repo.0.join("escape.txt").exists());
        let denied = run(&policy, r#"touch "$HOME/escape""#)?;
        ensure!(!denied.status.success(), "{denied:?}");
        assert!(!home.join("escape").exists());
        let committed = run(
            &policy,
            r#"echo yes > "$2" && echo ok > inside.txt && git add inside.txt && git commit -m "sandbox commit""#,
        )?;
        ensure!(committed.status.success(), "{committed:?}");
        assert_eq!(fs::read_to_string(&file)?, "yes\n");
        assert!(policy.worktree_path.join("inside.txt").is_file());
        assert!(
            run_git(&repo.0, &["log", "-1", "--oneline", "cage/direct/work"])?
                .contains("sandbox commit")
        );
        policy.disabled = true;
        ensure!(run(&policy, r#"touch "$1""#)?.status.success());
        assert!(repo.0.join("escape.txt").is_file());
        Ok(())
    }

    #[test]
    fn teardown_reaps_background_child_and_releases_worktree() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let output = Command::new(CAGE)
            .current_dir(&repo.0)
            .args([
                "run",
                "--name",
                "tree",
                "--",
                "sh",
                "-c",
                r#"sleep 30 & echo "CHILD=$!"; wait"#,
            ])
            .output()?;
        ensure!(output.status.success(), "{output:?}");
        let worktree_path = ctx.worktrees_dir.join("tree");
        let deadline = Instant::now() + Duration::from_secs(5);
        let child = loop {
            if let Some(bytes) = worktree::read_log(&ctx, "tree")? {
                let text = String::from_utf8_lossy(&bytes);
                if let Some(pid) = text.lines().find_map(|line| line.strip_prefix("CHILD=")) {
                    break pid.trim().parse::<u32>()?.to_string();
                }
            }
            ensure!(Instant::now() < deadline, "Child PID not emitted");
            thread::sleep(Duration::from_millis(20));
        };
        let alive = || -> Result<bool> {
            Ok(Command::new("kill")
                .args(["-0", &child])
                .output()?
                .status
                .success())
        };
        assert!(alive()?);
        let stopped = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(["stop", "tree"])
            .output()?;
        ensure!(stopped.status.success(), "{stopped:?}");
        let deadline = Instant::now() + Duration::from_secs(2);
        while alive()? {
            ensure!(Instant::now() < deadline, "Child {child} still running");
            thread::sleep(Duration::from_millis(20));
        }
        worktree::remove_worktree(&ctx, "tree", false)?;
        assert!(!worktree_path.exists());
        Ok(())
    }
}

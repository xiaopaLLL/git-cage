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
            .args(["run", "--no-tui", "--name", id]);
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
    let log = run_git(&repo.0, &["log", "-1", "--oneline", "cage/git-ok"])?;
    assert!(log.contains("sandbox commit"), "{log}");
    Ok(())
}

#[cfg(unix)]
mod unix {
    use super::*;
    use git_cage::{
        adapter::CommandSpec,
        runner::{TaskManager, TaskSpec},
        sandbox::SandboxPolicy,
    };
    use std::{
        sync::mpsc,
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

    fn policy(repo: &TempRepo, id: &str) -> Result<SandboxPolicy> {
        let ctx = git::discover(&repo.0)?;
        Ok(SandboxPolicy {
            worktree_path: worktree::create_worktree(&ctx, id, None)?,
            repo_root: ctx.repo_root,
            git_common_dir: ctx.git_common_dir,
            worktree_id: id.into(),
            extra_rw_paths: vec![],
            disabled: false,
        })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn landlock_allows_cage_commits_but_denies_main_and_tags() -> Result<()> {
        use git_cage::sandbox::{linux::LinuxSandboxDriver, prepare_sandbox_paths, SandboxDriver};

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
            run_git(&repo.0, &["rev-parse", "cage/namespace"])?,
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

    #[test]
    fn run_and_race_require_explicit_approval_without_sandbox() -> Result<()> {
        for subcommand in ["run", "race"] {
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
                    subcommand,
                    "--no-tui",
                    "--no-sandbox",
                    "--prompt",
                    "hello",
                ]);
                if subcommand == "race" {
                    command.args(["--agents", "local"]);
                } else {
                    command.args(["--agent", "local"]);
                }
                if unsafe_approval {
                    command.arg("--unsafe-auto-approve");
                }
                let output = command.output()?;
                ensure!(output.status.success(), "{output:?}");
                let warning = String::from_utf8(output.stderr)?;
                assert_eq!(
                    warning.contains(
                        "auto-approval without OS filesystem sandboxing (sandbox tier: Disabled)"
                    ),
                    unsafe_approval
                );
                let tasks = worktree::list_metadata(&git::discover(&repo.0)?)?;
                let received = fs::read_to_string(tasks[0].path.join("received"))?;
                assert_eq!(
                    received.trim(),
                    if unsafe_approval {
                        "--yes hello"
                    } else {
                        "hello"
                    }
                );
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trampoline_enforces_file_grants_and_supports_git() -> Result<()> {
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
            run_git(&repo.0, &["log", "-1", "--oneline", "cage/direct"])?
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
        let policy = policy(&repo, "tree")?;
        let (tx, rx) = mpsc::channel();
        let mut manager = TaskManager::new(tx);
        #[cfg(target_os = "linux")]
        let driver = git_cage::sandbox::linux::LinuxSandboxDriver::with_trampoline_exe(CAGE);
        #[cfg(target_os = "macos")]
        let driver = git_cage::sandbox::macos::MacOsSandboxDriver::new();
        let spec = TaskSpec {
            id: "tree".into(),
            agent_label: "local".into(),
            branch: worktree::branch_name("tree"),
            worktree_path: policy.worktree_path.clone(),
            port: 4000,
            command: CommandSpec {
                program: "sh".into(),
                args: vec!["-c".into(), r#"sleep 30 & echo "CHILD=$!"; wait"#.into()],
                extra_env: vec![],
                rw_config_dirs: vec![],
            },
            extra_env: vec![],
            base_commit: None,
            verify_cmd: None,
            verify_timeout: Duration::from_secs(300),
            rows: 24,
            cols: 80,
        };
        manager.spawn_sandboxed_task(spec, &driver, &policy)?;
        let parser = manager.tasks()[0].parser().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let child = loop {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
            let screen = parser.lock().unwrap().screen().contents();
            if let Some(pid) = screen.lines().find_map(|line| line.strip_prefix("CHILD=")) {
                break pid.parse::<u32>()?.to_string();
            }
        };
        let alive = || -> Result<bool> {
            Ok(Command::new("kill")
                .args(["-0", &child])
                .output()?
                .status
                .success())
        };
        assert!(alive()?);
        manager.terminate_all();
        let deadline = Instant::now() + Duration::from_secs(2);
        while alive()? {
            ensure!(Instant::now() < deadline, "Child {child} still running");
            thread::sleep(Duration::from_millis(20));
        }
        worktree::remove_worktree(&git::discover(&repo.0)?, "tree", false)?;
        assert!(!policy.worktree_path.exists());
        Ok(())
    }
}

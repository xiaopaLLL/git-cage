use anyhow::{ensure, Result};
use git_cage::{
    config::CageConfig,
    git::{current_branch, diff::*, discover, init_cage_dir, run_git, worktree::*, RepoContext},
    sandbox::hydrate::hydrate_worktree,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct TempRepo(PathBuf);

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl TempRepo {
    fn new() -> Result<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = std::env::temp_dir().join(format!("cage flow {} {stamp}", std::process::id()));
        fs::create_dir(&path)?;
        let repo = Self(path);
        let root = &repo.0;
        run_git(root, &["init", "-q"])?;
        run_git(root, &["config", "user.name", "Cage Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        fs::write(root.join("tracked"), "original\n")?;
        run_git(root, &["add", "tracked"])?;
        run_git(root, &["commit", "--no-gpg-sign", "-m", "initial"])?;
        Ok(repo)
    }

    fn cage(&self, args: &[&str]) -> Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&self.0)
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "cage {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }
}

fn assert_clean(ctx: &RepoContext) -> Result<()> {
    assert_eq!(list_worktrees(ctx)?.len(), 1);
    assert!(run_git(&ctx.repo_root, &["branch", "--list", "cage/*"])?.is_empty());
    assert!(list_metadata(ctx)?.is_empty());
    assert!(fs::read_dir(&ctx.worktrees_dir)?.next().is_none());
    Ok(())
}

#[test]
fn idempotent_init() -> Result<()> {
    let repo = TempRepo::new()?;
    let subdir = repo.0.join("subdir");
    fs::create_dir(&subdir)?;
    let ctx = discover(&subdir)?;
    let root = &ctx.repo_root;
    let exclude = root.join(".git").join("info").join("exclude");
    fs::write(&exclude, "existing")?;
    init_cage_dir(&ctx)?;
    assert!(!root.join(".gitignore").exists());
    init_cage_dir(&ctx)?;
    assert_eq!(fs::read_to_string(exclude)?, "existing\n.cage/\n");
    assert!(!root.join(".gitignore").exists());
    Ok(())
}

#[test]
fn hydration() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let root = &ctx.repo_root;
    fs::write(root.join(".env"), "fixture")?;
    fs::create_dir(root.join("node_modules"))?;
    let tree = create_worktree(&ctx, "alpha", Some("HEAD"))?;
    assert_eq!(current_branch(&tree)?, "cage/alpha");
    assert_eq!(discover(&tree)?.git_common_dir, ctx.git_common_dir);
    let config = CageConfig::default();
    let report = hydrate_worktree(root, &tree, &config, 0)?;
    assert!(report.port >= config.base_port);
    assert_eq!(report.copied, [Path::new(".env")]);
    assert_eq!(report.symlinked, [Path::new("node_modules")]);
    assert_eq!(
        fs::read_link(tree.join("node_modules"))?,
        root.join("node_modules")
    );
    assert_eq!(fs::read(tree.join(".env"))?, b"fixture");
    fs::write(tree.join(".env"), "changed")?;
    assert_eq!(fs::read(root.join(".env"))?, b"fixture");
    clean_all(&ctx, true)?;
    assert!(root.join("node_modules").is_dir());
    assert_clean(&ctx)
}

#[test]
fn changes_metadata_and_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let root = &ctx.repo_root;
    let tree = create_worktree(&ctx, "alpha", None)?;
    save_metadata(
        &ctx,
        &WorktreeMetadata {
            id: "alpha".into(),
            branch: branch_name("alpha"),
            path: tree.clone(),
            port: 4000,
            agent: None,
        },
    )?;
    assert_eq!(list_metadata(&ctx)?.len(), 1);
    assert_eq!(load_metadata(&ctx, "alpha")?.unwrap().path, tree);
    fs::write(tree.join("tracked"), "updated\n")?;
    fs::write(tree.join("untracked file"), "new")?;
    let entries = status_porcelain(&tree)?;
    assert!(entries.contains(&StatusEntry {
        code: " M".into(),
        path: "tracked".into()
    }));
    assert!(entries.contains(&StatusEntry {
        code: "??".into(),
        path: "untracked file".into()
    }));
    assert_eq!(
        diff_summary(&tree)?,
        DiffSummary {
            files_changed: 1,
            insertions: 1,
            deletions: 1
        }
    );
    assert!(remove_worktree(&ctx, "alpha", false).is_err());
    assert!(tree.exists());
    create_worktree(&ctx, "beta", None)?;
    run_git(root, &["branch", "cage/orphan"])?;
    assert_eq!(clean_all(&ctx, true)?, ["alpha", "beta", "orphan"]);
    assert_clean(&ctx)
}

#[test]
fn cli_lifecycle() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let ignore = repo.0.join(".gitignore");
    fs::write(&ignore, "fixture\n")?;
    assert!(repo
        .cage(&["init", "--write-config"])?
        .contains("Initialized"));
    assert!(repo.0.join(".cage.toml").is_file());
    assert_eq!(fs::read(ignore)?, b"fixture\n");
    let output = repo.cage(&["spawn", "Alpha", "--base", "HEAD"])?;
    let meta = load_metadata(&ctx, "alpha")?.unwrap();
    assert_eq!(meta.path, ctx.worktrees_dir.join("alpha"));
    assert_eq!(meta.branch, "cage/alpha");
    for field in [
        "cage/alpha",
        "copied=0",
        "symlinked=0",
        &format!("port={}", meta.port),
        &meta.path.display().to_string(),
    ] {
        assert!(output.contains(field), "{output}");
    }
    repo.cage(&["spawn", "beta"])?;
    assert_eq!(list_metadata(&ctx)?.len(), 2);
    assert!(repo
        .cage(&["clean", "--id", "alpha"])?
        .contains("Cleaned alpha"));
    assert!(load_metadata(&ctx, "alpha")?.is_none());
    assert!(ctx.worktrees_dir.join("beta").is_dir());
    assert!(repo.cage(&["clean", "--force"])?.contains("beta"));
    assert_clean(&ctx)
}

#[test]
fn failed_spawn_rolls_back() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    fs::write(
        repo.0.join(".cage.toml"),
        r#"[hydrate]
copy = [".."]
"#,
    )?;
    assert!(repo.cage(&["spawn", "invalid"]).is_err());
    assert_clean(&ctx)?;
    create_worktree(&ctx, "valid", None)?;
    assert!(repo.cage(&["clean", "--id", "valid"])?.contains("valid"));
    assert_clean(&ctx)
}

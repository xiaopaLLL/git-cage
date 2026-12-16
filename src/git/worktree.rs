use super::{
    check_directory, current_branch, diff::status_porcelain, init_cage_dir, run_git, RepoContext,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeMetadata {
    pub id: String,
    pub branch: String,
    pub path: PathBuf,
    pub port: u16,
    pub agent: Option<String>,
}

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AcceptReport {
    pub id: String,
    pub branch: String,
    pub target_branch: String,
    pub squashed: bool,
    pub auto_committed: bool,
    pub cleaned: Vec<String>,
}

pub fn sanitize_id(raw: &str) -> String {
    let id: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if id.is_empty() {
        "task".into()
    } else {
        id
    }
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(sanitize_id(id) == id, "Invalid cage task id {id:?}");
    Ok(())
}

pub fn branch_name(id: &str) -> String {
    format!("cage/{id}")
}

pub(crate) fn task_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    Ok(load_metadata(ctx, id)?
        .map(|meta| meta.path)
        .unwrap_or_else(|| ctx.worktrees_dir.join(id)))
}

pub fn accept_worktree(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
) -> Result<AcceptReport> {
    let id = sanitize_id(id);
    let branch = branch_name(&id);
    let root = &ctx.repo_root;
    run_git(
        root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .with_context(|| format!("Cannot find task branch {branch}"))?;
    let path = task_path(ctx, &id)?;
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main repository has uncommitted changes; commit or stash them before accepting a cage task"
    );

    let mut auto_committed = false;
    if path.try_exists().context("Checking task worktree")? {
        // Stale metadata or a branch switch must never snapshot another checkout.
        ensure!(
            super::discover(&path)?.git_common_dir == ctx.git_common_dir
                && current_branch(&path)? == branch,
            "Expected {branch} to be checked out at {}",
            path.display()
        );
        if !status_porcelain(&path)?.is_empty() {
            run_git(&path, &["add", "-A"])?;
            run_git(
                &path,
                &["commit", "-m", &format!("cage: snapshot changes from {id}")],
            )?;
            auto_committed = true;
        }
    }

    let target_branch = current_branch(root)?;
    if squash {
        run_git(root, &["merge", "--squash", &branch])?;
        ensure!(
            !super::git_output(root, &["diff", "--cached", "--name-only", "-z"])?.is_empty(),
            "No changes to merge from {branch}"
        );
        run_git(
            root,
            &["commit", "-m", &format!("cage: accept {id} (squash)")],
        )?;
    } else {
        run_git(root, &["merge", "--no-edit", &branch])?;
    }
    let cleaned = if keep {
        Vec::new()
    } else {
        clean_all(ctx, true)?
    };
    Ok(AcceptReport {
        id,
        branch,
        target_branch,
        squashed: squash,
        auto_committed,
        cleaned,
    })
}

fn git_path(path: &Path) -> Result<&str> {
    path.to_str().context("Worktree path is not UTF-8")
}

pub fn create_worktree(ctx: &RepoContext, id: &str, base_ref: Option<&str>) -> Result<PathBuf> {
    validate_id(id)?;
    init_cage_dir(ctx)?;
    let path = ctx.worktrees_dir.join(id);
    check_directory(&path)?;
    let branch = branch_name(id);
    let mut args = vec!["worktree", "add", "-b", &branch, "--", git_path(&path)?];
    args.extend(base_ref);
    run_git(&ctx.repo_root, &args)?;
    Ok(path)
}

pub fn list_worktrees(ctx: &RepoContext) -> Result<Vec<WorktreeEntry>> {
    let output = run_git(&ctx.repo_root, &["worktree", "list", "--porcelain"])?;
    let mut entries = Vec::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.push(WorktreeEntry {
                path: path.into(),
                branch: None,
                head: None,
            });
        } else if let Some(entry) = entries.last_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                entry.head = Some(head.into());
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                entry.branch = Some(branch.into());
            }
        }
    }
    Ok(entries)
}

fn remove_checkout(ctx: &RepoContext, path: &Path, force: bool) -> Result<()> {
    check_directory(path)?;
    if !path.try_exists().context("Checking worktree path")? {
        return Ok(());
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.extend(["--", git_path(path)?]);
    run_git(&ctx.repo_root, &args)?;
    if path
        .try_exists()
        .context("Checking for leftover worktree")?
    {
        fs::remove_dir_all(path).with_context(|| format!("Removing {}", path.display()))?;
    }
    Ok(())
}

fn cage_branches(ctx: &RepoContext) -> Result<Vec<String>> {
    let refs = run_git(
        &ctx.repo_root,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)",
            "refs/heads/cage/",
        ],
    )?;
    Ok(refs.lines().map(String::from).collect())
}

fn delete_branch(ctx: &RepoContext, branch: &str) -> Result<()> {
    run_git(&ctx.repo_root, &["branch", "-D", "--", branch])?;
    Ok(())
}

pub fn remove_worktree(ctx: &RepoContext, id: &str, force: bool) -> Result<()> {
    validate_id(id)?;
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    remove_checkout(ctx, &ctx.worktrees_dir.join(id), force)?;
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    let branch = branch_name(id);
    if cage_branches(ctx)?.contains(&branch) {
        delete_branch(ctx, &branch)?;
    }
    let path = metadata_path(ctx, id)?;
    match fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result.context("Removing task metadata"),
    }
}

pub fn clean_all(ctx: &RepoContext, force: bool) -> Result<Vec<String>> {
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    let mut cleaned = BTreeSet::new();
    for entry in list_worktrees(ctx)? {
        if entry.path.parent() == Some(&ctx.worktrees_dir) {
            remove_checkout(ctx, &entry.path, force)?;
            cleaned.insert(
                entry
                    .path
                    .file_name()
                    .context("Missing worktree id")?
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    for branch in cage_branches(ctx)? {
        if let Some(id) = branch.strip_prefix("cage/") {
            delete_branch(ctx, &branch)?;
            cleaned.insert(id.to_owned());
        }
    }
    for path in metadata_files(ctx)? {
        fs::remove_file(&path).with_context(|| format!("Removing {}", path.display()))?;
        if let Some(id) = path.file_stem() {
            cleaned.insert(id.to_string_lossy().into_owned());
        }
    }
    Ok(cleaned.into_iter().collect())
}

fn metadata_dir(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("meta");
    check_directory(&dir)?;
    Ok(dir)
}

fn metadata_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = metadata_dir(ctx)?.join(format!("{id}.json"));
    ensure!(
        !path.is_symlink(),
        "Refusing metadata symlink {}",
        path.display()
    );
    Ok(path)
}

fn metadata_files(ctx: &RepoContext) -> Result<Vec<PathBuf>> {
    let dir = metadata_dir(ctx)?;
    let mut files = Vec::new();
    if dir.try_exists().context("Checking metadata directory")? {
        for entry in fs::read_dir(dir).context("Listing metadata")? {
            let entry = entry.context("Reading metadata entry")?;
            if entry.path().extension().is_some_and(|ext| ext == "json")
                && entry
                    .file_type()
                    .context("Checking metadata file")?
                    .is_file()
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

pub fn save_metadata(ctx: &RepoContext, meta: &WorktreeMetadata) -> Result<()> {
    let path = metadata_path(ctx, &meta.id)?;
    fs::create_dir_all(metadata_dir(ctx)?).context("Creating metadata directory")?;
    let data = serde_json::to_vec_pretty(meta).context("Encoding metadata")?;
    fs::write(&path, data).with_context(|| format!("Writing {}", path.display()))
}

fn read_metadata(path: &Path) -> Result<Option<WorktreeMetadata>> {
    let data = match fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.with_context(|| format!("Reading {}", path.display()))?,
    };
    serde_json::from_slice(&data)
        .map(Some)
        .with_context(|| format!("Parsing {}", path.display()))
}

pub fn load_metadata(ctx: &RepoContext, id: &str) -> Result<Option<WorktreeMetadata>> {
    read_metadata(&metadata_path(ctx, id)?)
}

pub fn list_metadata(ctx: &RepoContext) -> Result<Vec<WorktreeMetadata>> {
    let mut entries = Vec::new();
    for path in metadata_files(ctx)? {
        if let Some(meta) = read_metadata(&path)? {
            entries.push(meta);
        }
    }
    Ok(entries)
}

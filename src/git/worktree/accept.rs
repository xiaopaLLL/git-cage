mod ignored;

use super::{
    acquire_scope_leases, acquire_task_lease, cleanup_control_files, cleanup_scope,
    cleanup_task_tmp_dir, delete_branch, git_path, load_metadata, lock_accept, remove_checkout,
    remove_scope, remove_task_files, resolve_task_branch, sanitize_id, TaskLease, WorktreeRecord,
};
use crate::event::VerifyOutcome;
use crate::git::{
    attached_branch, current_branch, diff::status_porcelain, git_output, resolve_git_dir, run_git,
    RepoContext,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct AcceptReport {
    pub branch: String,
    pub target_branch: String,
    pub squashed: bool,
    pub auto_committed: bool,
    pub cleaned: Vec<String>,
}

fn check_branch(root: &Path, branch: &str) -> Result<()> {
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
    Ok(())
}

fn check_result(record: &mut WorktreeRecord, allow_failed: bool) -> Result<()> {
    record.refresh_verification();
    let id = &record.id;
    let agent_failed = record.killed
        || record.last_error.is_some()
        || record.last_exit_code.is_some_and(|code| code != 0)
        || (record.has_run && record.last_exit_code.is_none());
    if agent_failed && !allow_failed {
        let reason = if record.killed {
            "was stopped".into()
        } else if record.last_error.is_some() {
            "reported a worker error".into()
        } else if let Some(code) = record.last_exit_code {
            format!("exited with code {code}")
        } else {
            "did not report an exit code".into()
        };
        bail!("Task '{id}' {reason}. Review the changes before using --allow-failed");
    }
    match record.last_verify {
        Some(VerifyOutcome::Stale) =>
            bail!("Verification is STALE. Run cage verify {id} before accepting"),
        Some(VerifyOutcome::Running | VerifyOutcome::Pending) =>
            bail!("Verification did not finish. Run cage verify {id} before accepting"),
        None if record.verify_cmd.is_some() && !agent_failed =>
            bail!("Missing verification result. Run cage verify {id} before accepting"),
        Some(VerifyOutcome::Failed { exit_code, .. }) if !allow_failed =>
            bail!("Verification failed (exit {exit_code}). Run cage verify {id} or explicitly accept with --allow-failed"),
        _ => Ok(()),
    }
}

pub fn accept_worktree(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
) -> Result<AcceptReport> {
    accept_with_policy(ctx, id, squash, keep, prune_others, false)
}

pub(crate) fn accept_with_policy(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
    allow_failed: bool,
) -> Result<AcceptReport> {
    let id = sanitize_id(id);
    let record = load_metadata(ctx, &id)?;
    let branch = resolve_task_branch(ctx, &id, record.as_ref())?;
    check_branch(&ctx.repo_root, &branch)?;
    let _accept_lock = lock_accept(ctx)?;
    let scope = if !keep && prune_others {
        let mut scope = cleanup_scope(ctx)?;
        scope.ids.insert(id.clone());
        Some(scope)
    } else {
        None
    };
    let leases: Vec<TaskLease> = match &scope {
        Some(scope) => acquire_scope_leases(ctx, &scope.ids)?,
        None => vec![acquire_task_lease(ctx, &id)?],
    };
    let root = &ctx.repo_root;
    let target_branch = attached_branch(root)?;
    let mut record = load_metadata(ctx, &id)?;
    let branch = resolve_task_branch(ctx, &id, record.as_ref())?;
    check_branch(root, &branch)?;
    if let Some(meta) = &mut record {
        check_result(meta, allow_failed)?;
    }
    let fallback = ctx.worktrees_dir.join(&id);
    let path = record.as_ref().map_or(&fallback, |meta| &meta.path);
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main repository has uncommitted changes; commit or stash them before accepting a cage task"
    );

    let mut auto_committed = false;
    if path.try_exists().context("Checking task worktree")? {
        // Stale metadata or a branch switch must never snapshot another checkout.
        ensure!(
            resolve_git_dir(path, "--git-common-dir")? == ctx.git_common_dir
                && current_branch(path)? == branch,
            "Expected {branch} to be checked out at {}",
            path.display()
        );
        auto_committed = match record.as_ref() {
            Some(meta) => snapshot(
                path,
                &id,
                &meta.hydrated_copies,
                &meta.hydrated_symlinks,
                meta.base_commit.as_deref(),
            )?,
            None => snapshot(path, &id, &[], &[], None)?,
        };
    }

    // Git's three-way merge may overwrite ignored paths even with --no-overwrite-ignore.
    // Refuse before touching the main checkout or entering the rollback path.
    ignored::check(root, &branch)?;
    if squash {
        let git_dir = resolve_git_dir(root, "--git-dir")?;
        if let Err(error) = squash_merge(root, &branch, &id) {
            rollback_squash(ctx, &git_dir)
                .with_context(|| format!("Squash failed ({error:#}) and rollback failed"))?;
            return Err(error.context("Squash merge aborted. Restored the main checkout"));
        }
    } else if let Err(error) = git_output(
        root,
        &["merge", "--no-edit", "--no-overwrite-ignore", &branch],
    ) {
        rollback_merge(root)
            .with_context(|| format!("Merge failed ({error:#}) and rollback failed"))?;
        return Err(
            error.context("Merge failed or conflicted. Merge aborted and main checkout restored")
        );
    }
    let cleaned = if keep {
        Vec::new()
    } else if prune_others {
        let scope = scope.as_ref().context("Missing cleanup scope")?;
        remove_scope(ctx, scope, true)?;
        scope.ids.iter().cloned().collect()
    } else {
        remove_checkout(ctx, &ctx.worktrees_dir.join(&id), true)?;
        run_git(&ctx.repo_root, &["worktree", "prune"])?;
        delete_branch(ctx, &branch, true)?;
        remove_task_files(ctx, [id.as_str()])?;
        cleanup_task_tmp_dir(ctx, &id)?;
        vec![id.clone()]
    };
    let _transition = super::lock_lifecycle(ctx)?;
    drop(leases);
    for cleaned_id in &cleaned {
        cleanup_control_files(ctx, cleaned_id)?;
    }
    Ok(AcceptReport {
        branch,
        target_branch,
        squashed: squash,
        auto_committed,
        cleaned,
    })
}

pub(crate) fn is_hydrated_path<'a>(
    path: &Path,
    excluded: impl IntoIterator<Item = &'a PathBuf>,
) -> bool {
    excluded
        .into_iter()
        .any(|prefix| path.starts_with(prefix.strip_prefix(".").unwrap_or(prefix)))
}

pub(crate) fn sensitive_file(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();
    if matches!(
        name.as_str(),
        ".env.example" | ".env.sample" | ".env.template"
    ) {
        return false;
    }
    let parent_name = path
        .parent()
        .and_then(Path::file_name)
        .map(|part| part.to_string_lossy().to_ascii_lowercase());
    if (parent_name.as_deref() == Some(".aws") && name == "credentials")
        || (parent_name.as_deref() == Some(".docker") && name == "config.json")
    {
        return true;
    }
    matches!(
        name.as_str(),
        ".env"
            | ".netrc"
            | ".git-credentials"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | ".npmrc"
            | ".pypirc"
            | "credentials.json"
    ) || name.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn staged_paths(path: &Path) -> Result<Vec<u8>> {
    git_output(
        path,
        &["diff", "--cached", "--no-renames", "--name-only", "-z"],
    )
}

fn check_sensitive_paths<'a>(
    path: &Path,
    base: &str,
    files: impl Iterator<Item = &'a Path>,
) -> Result<()> {
    let mut sensitive = Vec::new();
    for file in files.filter(|file| sensitive_file(file)) {
        let name = git_path(file)?;
        let tracked = git_output(
            path,
            &[
                "--literal-pathspecs",
                "ls-tree",
                "-r",
                "--name-only",
                "-z",
                "--end-of-options",
                base,
                "--",
                name,
            ],
        )?;
        if !tracked
            .split(|&byte| byte == 0)
            .any(|entry| entry == name.as_bytes())
        {
            sensitive.push(name);
        }
    }
    if !sensitive.is_empty() {
        bail!("Refusing to auto-commit sensitive files: {}. Remove them, commit them explicitly, or unstage them and add them to .gitignore", sensitive.join(", "));
    }
    Ok(())
}

fn snapshot(
    path: &Path,
    id: &str,
    copies: &[PathBuf],
    symlinks: &[PathBuf],
    base_commit: Option<&str>,
) -> Result<bool> {
    let base = base_commit.unwrap_or("HEAD");
    let hydrated = |file: &Path| is_hydrated_path(file, copies.iter().chain(symlinks));
    let mut changes = status_porcelain(path)?;
    changes.retain(|entry| !hydrated(&entry.path));
    check_sensitive_paths(path, base, changes.iter().map(|entry| entry.path.as_path()))?;
    // Restaging clean index entries can reject deletions or a force-added
    // file under an ignored directory. Only add actual working tree changes.
    let to_add = changes
        .iter()
        .filter(|entry| !entry.code.ends_with(' '))
        .map(|entry| git_path(&entry.path))
        .collect::<Result<Vec<_>>>()?;
    if !to_add.is_empty() {
        let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
        args.extend(to_add);
        git_output(path, &args)?;
    }

    // Limit the commit too: a hydrated file might already be staged by the task.
    let staged = staged_paths(path)?;
    let files = std::str::from_utf8(&staged)
        .context("Staged paths are not UTF-8")?
        .split_terminator('\0')
        .filter(|file| !hydrated(Path::new(file)))
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Ok(false);
    }
    check_sensitive_paths(path, base, files.iter().map(Path::new))?;
    let message = format!("cage: snapshot changes from {id}");
    let mut commit = vec![
        "--literal-pathspecs",
        "commit",
        "--only",
        "-m",
        &message,
        "--",
    ];
    commit.extend(files);
    git_output(path, &commit)?;
    Ok(true)
}

fn squash_merge(root: &Path, branch: &str, id: &str) -> Result<()> {
    git_output(
        root,
        &["merge", "--squash", "--no-overwrite-ignore", branch],
    )?;
    ensure!(
        !staged_paths(root)?.is_empty(),
        "No changes to merge from {branch}"
    );
    git_output(
        root,
        &["commit", "-m", &format!("cage: accept {id} (squash)")],
    )?;
    Ok(())
}

fn rollback_squash(ctx: &RepoContext, git_dir: &Path) -> Result<()> {
    git_output(&ctx.repo_root, &["reset", "--hard", "HEAD"])?;
    for dir in [git_dir, &ctx.git_common_dir] {
        let msg = dir.join("SQUASH_MSG");
        match fs::remove_file(&msg) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            result => result.with_context(|| format!("Removing {}", msg.display()))?,
        }
    }
    ensure!(
        status_porcelain(&ctx.repo_root)?.is_empty(),
        "Main checkout still has changes after squash reset"
    );
    Ok(())
}

fn rollback_merge(root: &Path) -> Result<()> {
    if git_output(root, &["merge", "--abort"]).is_err() || !status_porcelain(root)?.is_empty() {
        git_output(root, &["reset", "--merge"])?;
    }
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main checkout still has changes after abort"
    );
    Ok(())
}

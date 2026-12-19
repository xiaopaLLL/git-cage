use super::{accept::sensitive_file, WorktreeRecord};
use crate::{
    event::VerifyOutcome,
    git::{
        diff::{self, literal_path},
        git_output,
    },
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    path::{Component, Path, PathBuf},
};

/// A local change detector, not a persistent Git object. The branch OID covers
/// committed files. Porcelain v2 also includes index object IDs and file modes.
pub fn verification_fingerprint(record: &WorktreeRecord) -> Result<String> {
    fingerprint_from_status(record, &verification_status(record)?)
}

/// Reuse this scan only for display. Acceptance always takes its own snapshot.
pub(crate) fn inspect_worktree(record: &WorktreeRecord) -> Result<(Option<String>, Vec<PathBuf>)> {
    let changes = || diff::changed_files_since(&record.path, record.base_commit.as_deref());
    if !matches!(record.last_verify, Some(VerifyOutcome::Passed { .. }))
        || record.verify_fingerprint.is_none()
    {
        return Ok((None, changes()?));
    }
    let Ok(status) = verification_status(record) else {
        return Ok((None, changes()?));
    };
    // Hash errors invalidate PASS, but must not hide the changed paths.
    let fingerprint = fingerprint_from_status(record, &status).ok();
    // Verification disables rename/copy detection and forces submodules visible.
    // An added path can be a destination even without a matching deletion.
    let needs_normal_status = status.split(|&b| b == 0).any(|entry| match entry {
        [b'1', b' ', x, y, b' ', sub, ..] => *x == b'A' || *y == b'A' || *sub == b'S',
        [b'u', ..] => true,
        _ => false,
    });
    let paths = if needs_normal_status {
        changes()?
    } else {
        diff::changed_files_from_status(&record.path, record.base_commit.as_deref(), &status)?
    };
    Ok((fingerprint, paths))
}

fn verification_status(record: &WorktreeRecord) -> Result<Vec<u8>> {
    ensure!(
        !record.path.is_symlink()
            && record
                .path
                .join(".git")
                .try_exists()
                .context("Checking task Git directory")?,
        "Missing or invalid task checkout"
    );
    git_output(
        &record.path,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--no-renames",
            "--ignore-submodules=none",
            "--untracked-files=all",
        ],
    )
    .context("Inspecting the task for verification")
}

fn fingerprint_from_status(record: &WorktreeRecord, status: &[u8]) -> Result<String> {
    let mut digest = DefaultHasher::new();
    let mut has_head = false;
    for entry in status.split(|&b| b == 0).filter(|line| !line.is_empty()) {
        if let Some(oid) = entry.strip_prefix(b"# branch.oid ") {
            ensure!(
                oid != b"(initial)",
                "Verification requires a committed HEAD"
            );
            oid.hash(&mut digest);
            has_head = true;
            continue;
        }
        if entry.starts_with(b"# ") {
            if entry.starts_with(b"# branch.head ") {
                entry.hash(&mut digest);
            }
            continue;
        }
        let (path, deleted) = status_path(entry)?;
        if record
            .hydrated_copies
            .iter()
            .chain(&record.hydrated_symlinks)
            .any(|prefix| path.starts_with(prefix.strip_prefix(".").unwrap_or(prefix)))
        {
            continue;
        }
        entry.hash(&mut digest);
        if !deleted {
            hash_worktree_file(&record.path, &path, &mut digest)?;
        }
    }
    ensure!(has_head, "Missing HEAD in task status");
    Ok(format!("v1:{:016x}", digest.finish()))
}

fn status_path(entry: &[u8]) -> Result<(PathBuf, bool)> {
    let (name, deleted) = if let Some(name) = entry.strip_prefix(b"? ") {
        (name, false)
    } else if entry.starts_with(b"1 ") {
        // 1 XY sub mH mI mW hH hI path. Spaces in the path remain literal.
        let mut fields = entry.splitn(9, |&b| b == b' ');
        let mode = fields.nth(5).context("Missing worktree mode")?;
        let name = fields.nth(2).context("Missing worktree path")?;
        (name, mode == b"000000")
    } else {
        bail!("Cannot verify an unmerged or unsupported Git status")
    };
    let path = literal_path(name)?;
    ensure!(
        path.file_name().is_some() && path.components().all(|c| matches!(c, Component::Normal(_))),
        "Invalid path in task status"
    );
    Ok((path, deleted))
}

fn hash_worktree_file(root: &Path, path: &Path, digest: &mut DefaultHasher) -> Result<()> {
    ensure!(
        !sensitive_file(path),
        "Cannot fingerprint a sensitive file. Remove or ignore it before verification"
    );
    let mut file = root.to_path_buf();
    for component in path.parent().context("Missing file parent")?.components() {
        file.push(component);
        ensure!(
            fs::symlink_metadata(&file)
                .context("Inspecting verification parent")?
                .is_dir(),
            "Refusing to fingerprint through a symlink or non-directory"
        );
    }
    file.push(path.file_name().context("Missing file name")?);
    let metadata = fs::symlink_metadata(&file).context("Inspecting verification input")?;
    if metadata.is_symlink() {
        digest.write_u8(1);
        fs::read_link(&file)
            .context("Reading verification symlink target")?
            .as_os_str()
            .as_encoded_bytes()
            .hash(digest);
        return Ok(());
    }
    ensure!(
        metadata.is_file(),
        "Cannot verify special file or nested repository {}",
        path.display()
    );
    digest.write_u8(0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        digest.write_u32(metadata.permissions().mode() & 0o111);
    }
    digest.write_u64(metadata.len());
    let mut reader = fs::File::open(file).context("Opening verification input")?;
    let mut buffer = [0; 32 * 1024];
    let mut remaining = metadata.len();
    while remaining > 0 {
        let n = remaining.min(buffer.len() as u64) as usize;
        reader
            .read_exact(&mut buffer[..n])
            .context("Reading verification input")?;
        digest.write(&buffer[..n]);
        remaining -= n as u64;
    }
    ensure!(
        reader
            .read(&mut buffer[..1])
            .context("Checking verification input length")?
            == 0,
        "File grew during verification snapshot"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{run_git, tests::TempRepo};

    fn fixture() -> Result<(TempRepo, WorktreeRecord)> {
        let repo = TempRepo::new()?;
        let root = &repo.0;
        run_git(root, &["config", "user.name", "Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        fs::write(root.join("tracked"), "base")?;
        run_git(root, &["add", "tracked"])?;
        run_git(root, &["commit", "--no-gpg-sign", "-m", "base"])?;
        let record = serde_json::from_value(serde_json::json!({
            "id": "test", "branch": "cage/test/work", "path": root, "port": 4000,
            "hydrated_copies": ["local"], "hydrated_symlinks": ["link"]
        }))?;
        Ok((repo, record))
    }

    #[test]
    fn inspection_counts_rename_once_and_keeps_verification_bytes() -> Result<()> {
        let (repo, mut record) = fixture()?;
        record.base_commit = Some(run_git(&repo.0, &["rev-parse", "HEAD"])?);
        record.last_verify = Some(VerifyOutcome::Passed {
            summary: String::new(),
        });
        run_git(&repo.0, &["mv", "tracked", "new name"])?;
        record.verify_fingerprint = Some(verification_fingerprint(&record)?);
        let (current, paths) = inspect_worktree(&record)?;
        assert_eq!(current, record.verify_fingerprint);
        assert_eq!(paths, [PathBuf::from("new name")]);
        fs::write(repo.0.join(".env"), [])?;
        let (current, paths) = inspect_worktree(&record)?;
        assert!(current.is_none());
        assert!(paths.contains(&PathBuf::from(".env")));
        Ok(())
    }

    #[test]
    fn fingerprint_covers_head_index_and_same_length_edits() -> Result<()> {
        let (repo, record) = fixture()?;
        let root = &repo.0;
        let snapshot = || verification_fingerprint(&record);
        let base = snapshot()?;
        run_git(
            root,
            &["commit", "--no-gpg-sign", "--allow-empty", "-m", "bump"],
        )?;
        assert_ne!(snapshot()?, base);
        let tracked = root.join("tracked");
        fs::write(&tracked, "edit")?;
        let dirty = snapshot()?;
        fs::write(&tracked, "more")?;
        assert_ne!(snapshot()?, dirty);
        run_git(root, &["add", "tracked"])?;
        fs::write(&tracked, "last")?;
        let staged = snapshot()?;
        fs::write(&tracked, "edit")?;
        run_git(root, &["add", "tracked"])?;
        fs::write(&tracked, "last")?;
        assert_ne!(snapshot()?, staged);
        fs::remove_file(tracked)?;
        let deleted = snapshot()?;
        run_git(root, &["add", "-u"])?;
        assert_ne!(snapshot()?, deleted);
        Ok(())
    }

    #[test]
    fn fingerprint_skips_hydrated_and_ignored_paths_but_covers_new_files() -> Result<()> {
        let (repo, record) = fixture()?;
        let root = &repo.0;
        let snapshot = || verification_fingerprint(&record);
        let base = snapshot()?;
        fs::write(root.join(".git").join("info").join("exclude"), "build\n")?;
        fs::write(root.join("build"), "output")?;
        fs::create_dir(root.join("local"))?;
        fs::write(root.join("local").join("asset"), "output")?;
        fs::write(root.join("link"), "output")?;
        run_git(root, &["add", "local", "link"])?;
        assert_eq!(snapshot()?, base);
        let file = root.join("new file");
        let mut bytes = vec![1; 100_000];
        fs::write(&file, &bytes)?;
        let added = snapshot()?;
        assert_ne!(added, base);
        bytes[50_000] = 2;
        fs::write(file, bytes)?;
        assert_ne!(snapshot()?, added);
        fs::write(root.join(".env"), [])?;
        assert!(snapshot().is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn fingerprint_tracks_executable_bit_and_link_target_without_following() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (repo, record) = fixture()?;
        let root = &repo.0;
        let snapshot = || verification_fingerprint(&record);
        let file = root.join("script");
        fs::write(&file, "file")?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        let initial = snapshot()?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        assert_ne!(snapshot()?, initial);
        let link = root.join("shortcut");
        symlink("missing-one", &link)?;
        let first = snapshot()?;
        fs::remove_file(&link)?;
        symlink("missing-two", link)?;
        assert_ne!(snapshot()?, first);
        Ok(())
    }
}

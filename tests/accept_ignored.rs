mod common;

use anyhow::Result;
use common::TempRepo;
use git_cage::git::{diff::status_porcelain, discover, run_git, worktree};
use std::{fs, io::Write, path::PathBuf};

fn fixture() -> Result<(TempRepo, PathBuf)> {
    let repo = TempRepo::new("cage-accept-ignored")?;
    repo.commit_config("")?;
    let ctx = discover(&repo.0)?;
    let tree = worktree::create_worktree(&ctx, "alpha", None)?;
    let mut exclude = fs::OpenOptions::new()
        .append(true)
        .open(ctx.git_common_dir.join("info").join("exclude"))?;
    writeln!(exclude, "\n/local.dat\n/cache\n/store\n")?;
    Ok((repo, tree))
}

#[test]
fn merge_and_squash_preserve_ignored_files_and_prefix_conflicts() -> Result<()> {
    let (repo, tree) = fixture()?;
    let root = &repo.0;
    fs::write(root.join("local.dat"), "original")?;
    fs::write(root.join("store"), "file blocking directory")?;
    fs::create_dir(root.join("cache"))?;
    let nested = root.join("cache").join("my file");
    fs::write(&nested, "ignored child")?;

    fs::write(tree.join("local.dat"), "incoming")?;
    fs::create_dir(tree.join("store"))?;
    fs::write(tree.join("store").join("new"), "incoming")?;
    fs::write(tree.join("cache"), "incoming")?;
    run_git(&tree, &["add", "-f", "local.dat", "cache", "store"])?;

    for diverged in [false, true] {
        if diverged {
            run_git(root, &["commit", "--allow-empty", "-m", "diverged"])?;
        }
        let head = run_git(root, &["rev-parse", "HEAD"])?;
        for args in [&["accept", "alpha"][..], &["accept", "alpha", "--squash"]] {
            let output = repo.output(args)?;
            assert!(!output.status.success(), "{args:?}");
            let error = String::from_utf8(output.stderr)?;
            for fragment in [
                "Refusing to overwrite ignored",
                "local.dat",
                "store",
                "cache",
            ] {
                assert!(error.contains(fragment), "{error}");
            }
            assert_eq!(fs::read(root.join("local.dat"))?, b"original");
            assert_eq!(fs::read(root.join("store"))?, b"file blocking directory");
            assert_eq!(fs::read(&nested)?, b"ignored child");
            assert_eq!(fs::read(tree.join("local.dat"))?, b"incoming");
            assert_eq!(run_git(root, &["rev-parse", "HEAD"])?, head);
            assert!(status_porcelain(root)?.is_empty());
            assert!(!root.join(".git").join("SQUASH_MSG").exists());
            assert!(!root.join(".git").join("MERGE_HEAD").exists());
        }
    }
    Ok(())
}

#[test]
fn unrelated_ignored_sibling_does_not_prevent_accept() -> Result<()> {
    let (repo, tree) = fixture()?;
    for root in [&repo.0, &tree] {
        fs::create_dir(root.join("cache"))?;
    }
    let original = repo.0.join("cache").join("local");
    fs::write(&original, "original")?;
    fs::write(tree.join("cache").join("incoming"), "added")?;
    run_git(&tree, &["add", "-f", "cache"])?;
    repo.cage(&["accept", "alpha"])?;
    assert_eq!(fs::read(original)?, b"original");
    assert_eq!(fs::read(repo.0.join("cache").join("incoming"))?, b"added");
    Ok(())
}

#[cfg(windows)]
#[test]
fn ignored_case_alias_cannot_be_overwritten_by_three_way_merge() -> Result<()> {
    let (repo, tree) = fixture()?;
    let local = repo.0.join("local.dat");
    fs::write(&local, "original")?;
    if !repo.0.join("LOCAL.DAT").exists() {
        return Ok(()); // A Windows directory can opt in to case sensitivity.
    }
    run_git(&repo.0, &["commit", "--allow-empty", "-m", "diverged"])?;
    fs::write(tree.join("LOCAL.DAT"), "incoming")?;
    run_git(&tree, &["add", "-f", "LOCAL.DAT"])?;
    let output = repo.output(&["accept", "alpha"])?;
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr)?;
    assert!(error.contains("Refusing to overwrite ignored"), "{error}");
    assert_eq!(fs::read(local)?, b"original");
    Ok(())
}

#[test]
fn tracked_file_and_directory_replacements_allow_only_tracked_paths() -> Result<()> {
    let (repo, tree) = fixture()?;
    fs::write(tree.join("store"), "tracked")?;
    fs::create_dir(tree.join("cache"))?;
    fs::write(tree.join("cache").join("tracked"), "tracked")?;
    run_git(&tree, &["add", "-f", "store", "cache"])?;
    repo.cage(&["accept", "alpha", "--keep"])?;

    run_git(&tree, &["rm", "-r", "store", "cache"])?;
    fs::create_dir(tree.join("store"))?;
    fs::write(tree.join("store").join("new"), "added")?;
    fs::write(tree.join("cache"), "replacement")?;
    run_git(&tree, &["add", "-f", "store", "cache"])?;
    run_git(&tree, &["commit", "-m", "swap"])?;
    let local = repo.0.join("cache").join("local");
    fs::write(&local, "ignored")?;
    let output = repo.output(&["accept", "alpha"])?;
    assert!(!output.status.success());
    assert_eq!(fs::read(&local)?, b"ignored");

    fs::remove_file(local)?;
    repo.cage(&["accept", "alpha"])?;
    assert_eq!(fs::read(repo.0.join("cache"))?, b"replacement");
    assert_eq!(fs::read(repo.0.join("store").join("new"))?, b"added");
    Ok(())
}

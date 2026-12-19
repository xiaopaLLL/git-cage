use super::{
    diff, run_git,
    worktree::{self, is_hydrated_path, sensitive_file},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fmt::Write,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const SINGLE_FILE_LIMIT: usize = 64 * 1024;
const TOTAL_DIFF_LIMIT: usize = 256 * 1024;
const TRUNCATED_DIFF: &str = "\n[Diff truncated at 256 KiB]\n";
const TRUNCATION_NOTE: &str = "exceeds 64 KiB preview limit; full equality unchecked";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompareTaskSide {
    pub id: String,
    pub base_commit: Option<String>,
    pub head_commit: Option<String>,
    pub worktree_exists: bool,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub untracked_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedFileComparison {
    pub path: String,
    pub same_content: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CompareReport {
    pub same_base: bool,
    pub identical: bool,
    pub only_a: Vec<String>,
    pub only_b: Vec<String>,
    pub both_modified: Vec<SharedFileComparison>,
    pub diff_text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileEntry {
    Missing,
    Sensitive,
    Symlink(Vec<u8>),
    Regular {
        len: u64,
        bytes: Vec<u8>,
        truncated: bool,
        binary: bool,
    },
    Other,
}

pub fn compare_worktrees(
    side_a: &worktree::WorktreeRecord,
    side_b: &worktree::WorktreeRecord,
    stat_only: bool,
) -> Result<(CompareTaskSide, CompareTaskSide, CompareReport)> {
    let (task_a, changed_a) = inspect_side(side_a)?;
    let (task_b, changed_b) = inspect_side(side_b)?;
    let same_base = side_a.base_commit.is_some() && side_a.base_commit == side_b.base_commit;

    let mut union = BTreeSet::new();
    union.extend(changed_a.iter().cloned());
    union.extend(changed_b.iter().cloned());

    let mut report = CompareReport {
        same_base,
        identical: task_a.worktree_exists && task_b.worktree_exists,
        ..Default::default()
    };
    let mut diffs = Vec::new();
    for path in union {
        let in_a = changed_a.contains(&path);
        let in_b = changed_b.contains(&path);
        let entry_a = read_entry(&side_a.path, &path);
        let entry_b = read_entry(&side_b.path, &path);
        let equal = entries_equal(&entry_a, &entry_b);
        if !equal {
            report.identical = false;
        }
        if in_a && !in_b {
            report.only_a.push(path.clone());
        } else if in_b && !in_a {
            report.only_b.push(path.clone());
        } else if in_a && in_b {
            let note = if equal {
                None
            } else {
                comparison_note(&entry_a, &entry_b)
            };
            report.both_modified.push(SharedFileComparison {
                path: path.clone(),
                same_content: equal,
                note,
            });
        }
        if !equal {
            diffs.push((path, entry_a, entry_b));
        }
    }
    if !stat_only {
        for (path, entry_a, entry_b) in diffs {
            if report.truncated {
                break;
            }
            let chunk = build_file_diff(&path, &entry_a, &entry_b)?;
            append_diff(&mut report.diff_text, &chunk, &mut report.truncated);
        }
    }
    Ok((task_a, task_b, report))
}

fn inspect_side(side: &worktree::WorktreeRecord) -> Result<(CompareTaskSide, BTreeSet<String>)> {
    let worktree_exists = side.path.is_dir();
    let mut changed = BTreeSet::new();
    let mut head_commit = None;
    let mut files_changed = 0;
    let mut insertions = 0;
    let mut deletions = 0;
    let mut untracked_files = 0;
    if worktree_exists {
        head_commit = run_git(&side.path, &["rev-parse", "HEAD"]).ok();
        let hydrated = |path: &Path| {
            is_hydrated_path(
                path,
                side.hydrated_copies.iter().chain(&side.hydrated_symlinks),
            )
        };
        let paths = diff::changed_files_since(&side.path, side.base_commit.as_deref())
            .with_context(|| format!("Listing changed files for task '{}'", side.id))?;
        for path in paths {
            if !hydrated(&path) {
                changed.insert(normalize_path(&path));
            }
        }
        let view = diff::task_diff_stat(&side.path, side.base_commit.as_deref())
            .with_context(|| format!("Computing diff stat for task '{}'", side.id))?;
        files_changed = view.summary.files_changed;
        insertions = view.summary.insertions;
        deletions = view.summary.deletions;
        untracked_files = view
            .untracked
            .iter()
            .filter(|path| !hydrated(path.as_path()))
            .count();
    }
    let task = CompareTaskSide {
        id: side.id.clone(),
        base_commit: side.base_commit.clone(),
        head_commit,
        worktree_exists,
        files_changed,
        insertions,
        deletions,
        untracked_files,
    };
    Ok((task, changed))
}

fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn safe_relative_components(rel_path: &str) -> Option<Vec<&str>> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\0')
        || rel_path.contains('\\')
    {
        return None;
    }
    #[cfg(windows)]
    if rel_path.contains(':') {
        return None;
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    if parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return None;
    }
    Some(parts)
}

fn read_entry(root: &Path, rel_path: &str) -> FileEntry {
    let Some(parts) = safe_relative_components(rel_path) else {
        return FileEntry::Missing;
    };
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return FileEntry::Missing;
    };
    if !root_meta.is_dir() || is_link(&root_meta) {
        return FileEntry::Missing;
    }
    let mut current = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        current.push(*part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() && !is_link(&meta) => {}
            _ => return FileEntry::Missing,
        }
    }
    let full = current.join(parts[parts.len() - 1]);
    let meta = match fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(_) => return FileEntry::Missing,
    };
    let mut relative = PathBuf::new();
    for part in &parts {
        relative.push(*part);
    }
    if sensitive_file(&relative) {
        return FileEntry::Sensitive;
    }
    if is_link(&meta) {
        return match fs::read_link(&full) {
            Ok(target) => FileEntry::Symlink(target.into_os_string().into_encoded_bytes()),
            Err(_) => FileEntry::Missing,
        };
    }
    if !meta.is_file() {
        return FileEntry::Other;
    }
    read_regular(&full, &meta)
}

fn read_regular(full: &Path, meta: &fs::Metadata) -> FileEntry {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let Ok(file) = options.open(full) else {
        return FileEntry::Missing;
    };
    let Ok(opened) = file.metadata() else {
        return FileEntry::Missing;
    };
    if !opened.is_file() || is_link(&opened) {
        return FileEntry::Missing;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
            return FileEntry::Missing;
        }
    }
    let mut data = Vec::new();
    if file
        .take(SINGLE_FILE_LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .is_err()
    {
        return FileEntry::Missing;
    }
    let truncated = data.len() > SINGLE_FILE_LIMIT;
    if truncated {
        data.truncate(SINGLE_FILE_LIMIT);
    }
    let binary = data.contains(&0)
        || match std::str::from_utf8(&data) {
            Ok(_) => false,
            Err(error) => !truncated || error.error_len().is_some(),
        };
    FileEntry::Regular {
        len: meta.len(),
        bytes: data,
        truncated,
        binary,
    }
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes directory junctions and other reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn entries_equal(a: &FileEntry, b: &FileEntry) -> bool {
    match (a, b) {
        (FileEntry::Missing, FileEntry::Missing) => true,
        (FileEntry::Symlink(left), FileEntry::Symlink(right)) => left == right,
        (
            FileEntry::Regular {
                len: len_a,
                bytes: bytes_a,
                truncated: truncated_a,
                ..
            },
            FileEntry::Regular {
                len: len_b,
                bytes: bytes_b,
                truncated: truncated_b,
                ..
            },
        ) => !*truncated_a && !*truncated_b && len_a == len_b && bytes_a == bytes_b,
        _ => false,
    }
}

fn truncation_unchecked(a: &FileEntry, b: &FileEntry) -> bool {
    match (a, b) {
        (
            FileEntry::Regular {
                len: len_a,
                bytes: bytes_a,
                truncated: truncated_a,
                ..
            },
            FileEntry::Regular {
                len: len_b,
                bytes: bytes_b,
                truncated: truncated_b,
                ..
            },
        ) => (*truncated_a || *truncated_b) && len_a == len_b && bytes_a == bytes_b,
        _ => false,
    }
}

fn comparison_note(a: &FileEntry, b: &FileEntry) -> Option<String> {
    if matches!(a, FileEntry::Sensitive) || matches!(b, FileEntry::Sensitive) {
        return Some("sensitive file skipped".into());
    }
    if truncation_unchecked(a, b) {
        return Some(TRUNCATION_NOTE.into());
    }
    match (a, b) {
        (FileEntry::Symlink(_), FileEntry::Symlink(_)) => Some("symlink target differs".into()),
        (FileEntry::Symlink(_), _) | (_, FileEntry::Symlink(_)) => Some("file type differs".into()),
        (FileEntry::Regular { binary: true, .. }, _)
        | (_, FileEntry::Regular { binary: true, .. }) => Some("binary file differs".into()),
        (FileEntry::Other, _) | (_, FileEntry::Other) => Some("non-regular file skipped".into()),
        _ => None,
    }
}

fn regular_binary(entry: &FileEntry) -> bool {
    matches!(entry, FileEntry::Regular { binary: true, .. })
}

fn decode_text(bytes: &[u8], truncated: bool) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(error) => {
            let valid = &bytes[..error.valid_up_to()];
            if truncated && error.error_len().is_none() {
                String::from_utf8_lossy(valid).into_owned()
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            }
        }
    }
}

fn text_view(entry: &FileEntry) -> (String, bool) {
    match entry {
        FileEntry::Regular {
            bytes,
            truncated,
            binary: false,
            ..
        } => {
            let mut text = decode_text(bytes, *truncated);
            if *truncated && !text.ends_with('\n') {
                text.push('\n');
            }
            (text, *truncated)
        }
        _ => (String::new(), false),
    }
}

fn build_file_diff(path: &str, a: &FileEntry, b: &FileEntry) -> Result<String> {
    let mut out = String::new();
    writeln!(out, "diff --git a/{path} b/{path}")?;
    if matches!(a, FileEntry::Sensitive) || matches!(b, FileEntry::Sensitive) {
        writeln!(out, "[Skipped sensitive file: contents not read]")?;
        return Ok(out);
    }
    if truncation_unchecked(a, b) {
        writeln!(
            out,
            "[Preview truncated at 64 KiB; full equality unchecked]"
        )?;
        return Ok(out);
    }
    if matches!(a, FileEntry::Symlink(_)) || matches!(b, FileEntry::Symlink(_)) {
        writeln!(out, "symlink target changed")?;
        return Ok(out);
    }
    if regular_binary(a) || regular_binary(b) {
        writeln!(out, "Binary files a/{path} and b/{path} differ")?;
        return Ok(out);
    }
    if matches!(a, FileEntry::Other) || matches!(b, FileEntry::Other) {
        writeln!(out, "[Skipped non-regular file]")?;
        return Ok(out);
    }
    let (old_text, old_truncated) = text_view(a);
    let (new_text, new_truncated) = text_view(b);
    if matches!(a, FileEntry::Missing) {
        writeln!(out, "--- /dev/null")?;
    } else {
        writeln!(out, "--- a/{path}")?;
    }
    if matches!(b, FileEntry::Missing) {
        writeln!(out, "+++ /dev/null")?;
    } else {
        writeln!(out, "+++ b/{path}")?;
    }
    write_unified_hunks(&old_text, &new_text, &mut out)?;
    if old_truncated || new_truncated {
        writeln!(
            out,
            "[File preview truncated at 64 KiB; comparison may be incomplete]"
        )?;
    }
    Ok(out)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split_inclusive('\n').collect()
    }
}

fn write_unified_hunks(old_text: &str, new_text: &str, out: &mut String) -> Result<()> {
    let old = split_lines(old_text);
    let new = split_lines(new_text);
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    if prefix == old.len() && prefix == new.len() {
        return Ok(());
    }
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let before = prefix.min(3);
    let after = suffix.min(3);
    let start = prefix - before;
    let old_span = before + old_mid.len() + after;
    let new_span = before + new_mid.len() + after;
    let old_start = if old_span == 0 { start } else { start + 1 };
    let new_start = if new_span == 0 { start } else { start + 1 };
    writeln!(out, "@@ -{old_start},{old_span} +{new_start},{new_span} @@")?;
    for &line in &old[start..prefix] {
        push_diff_line(out, ' ', line);
    }
    if old_mid.len() + new_mid.len() <= 200 {
        write_lcs_diff(old_mid, new_mid, out);
    } else {
        for &line in old_mid {
            push_diff_line(out, '-', line);
        }
        for &line in new_mid {
            push_diff_line(out, '+', line);
        }
    }
    let suffix_start = old.len() - suffix;
    for &line in &old[suffix_start..suffix_start + after] {
        push_diff_line(out, ' ', line);
    }
    Ok(())
}

fn write_lcs_diff(old: &[&str], new: &[&str], out: &mut String) {
    let rows = old.len();
    let cols = new.len();
    if rows == 0 {
        for &line in new {
            push_diff_line(out, '+', line);
        }
        return;
    }
    if cols == 0 {
        for &line in old {
            push_diff_line(out, '-', line);
        }
        return;
    }
    let stride = cols + 1;
    let mut table = vec![0usize; (rows + 1) * stride];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            table[i * stride + j] = if old[i] == new[j] {
                table[(i + 1) * stride + (j + 1)] + 1
            } else {
                table[(i + 1) * stride + j].max(table[i * stride + (j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < rows && j < cols {
        if old[i] == new[j] {
            push_diff_line(out, ' ', old[i]);
            i += 1;
            j += 1;
        } else if table[(i + 1) * stride + j] >= table[i * stride + (j + 1)] {
            push_diff_line(out, '-', old[i]);
            i += 1;
        } else {
            push_diff_line(out, '+', new[j]);
            j += 1;
        }
    }
    while i < rows {
        push_diff_line(out, '-', old[i]);
        i += 1;
    }
    while j < cols {
        push_diff_line(out, '+', new[j]);
        j += 1;
    }
}

fn push_diff_line(out: &mut String, marker: char, line: &str) {
    out.push(marker);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
        out.push_str("\\ No newline at end of file\n");
    }
}

fn append_diff(out: &mut String, chunk: &str, truncated: &mut bool) {
    if *truncated || chunk.is_empty() {
        return;
    }
    if out.len() + chunk.len() <= TOTAL_DIFF_LIMIT {
        out.push_str(chunk);
        return;
    }
    let budget = TOTAL_DIFF_LIMIT.saturating_sub(TRUNCATED_DIFF.len());
    if out.len() >= budget {
        truncate_string(out, budget);
    } else {
        let take = (budget - out.len()).min(chunk.len());
        let end = floor_char_boundary(chunk, take);
        out.push_str(&chunk[..end]);
    }
    out.push_str(TRUNCATED_DIFF);
    *truncated = true;
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn truncate_string(text: &mut String, limit: usize) {
    let end = floor_char_boundary(text, limit);
    text.truncate(end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    fn init_repo(files: &[(&str, &str)]) -> Result<(TempRepo, String)> {
        let repo = TempRepo::new()?;
        let root = &repo.0;
        run_git(root, &["config", "user.name", "Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        run_git(root, &["config", "commit.gpgsign", "false"])?;
        for (name, content) in files {
            fs::write(root.join(name), content)?;
        }
        if !files.is_empty() {
            run_git(root, &["add", "."])?;
        }
        run_git(
            root,
            &["commit", "--allow-empty", "--no-gpg-sign", "-m", "base"],
        )?;
        let base = run_git(root, &["rev-parse", "HEAD"])?;
        Ok((repo, base))
    }

    fn commit_all(root: &Path, message: &str) -> Result<String> {
        run_git(root, &["add", "."])?;
        run_git(
            root,
            &["commit", "--allow-empty", "--no-gpg-sign", "-m", message],
        )?;
        run_git(root, &["rev-parse", "HEAD"])
    }

    fn add_worktree(repo: &TempRepo, name: &str, base: &str) -> Result<PathBuf> {
        let path = repo.0.join(name);
        let path_str = path.to_str().context("Invalid test worktree path")?;
        run_git(&repo.0, &["worktree", "add", "--detach", path_str, base])?;
        Ok(path)
    }

    fn make_record(id: &str, path: &Path, base: Option<&str>) -> Result<worktree::WorktreeRecord> {
        let mut value = serde_json::json!({
            "id": id,
            "branch": format!("cage/{id}/work"),
            "path": path.to_path_buf(),
            "port": 4100,
            "hydrated_copies": [],
            "hydrated_symlinks": [],
        });
        if let Some(base) = base {
            value["base_commit"] = serde_json::json!(base);
        }
        Ok(serde_json::from_value(value)?)
    }

    #[cfg(unix)]
    fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_file(target, link)
    }

    #[test]
    fn identical_tasks_without_edits_and_with_same_edits() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;

        let (task_a, task_b, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(task_a.worktree_exists && task_b.worktree_exists);
        assert_eq!(task_a.head_commit.as_deref(), Some(base.as_str()));
        assert_eq!(task_b.head_commit.as_deref(), Some(base.as_str()));
        assert_eq!(task_a.files_changed, 0);
        assert_eq!(task_a.untracked_files, 0);
        assert!(report.same_base);
        assert!(report.identical);
        assert!(report.only_a.is_empty() && report.only_b.is_empty());
        assert!(report.both_modified.is_empty());
        assert!(report.diff_text.is_empty());
        assert!(!report.truncated);

        fs::write(path_a.join("tracked.txt"), "same edit\n")?;
        fs::write(path_b.join("tracked.txt"), "same edit\n")?;
        let (task_a, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert_eq!(task_a.files_changed, 1);
        assert_eq!(task_a.insertions, 1);
        assert_eq!(task_a.deletions, 1);
        assert!(report.identical);
        assert!(report.only_a.is_empty() && report.only_b.is_empty());
        assert_eq!(report.both_modified.len(), 1);
        let shared = &report.both_modified[0];
        assert_eq!(shared.path, "tracked.txt");
        assert!(shared.same_content);
        assert!(shared.note.is_none());
        assert!(report.diff_text.is_empty());
        Ok(())
    }

    #[test]
    fn same_base_partitions_only_and_both_modified() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n"), ("same.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        fs::write(path_a.join("only_a.txt"), "from a\n")?;
        fs::write(path_b.join("only_b.txt"), "from b\n")?;
        fs::write(path_a.join("same.txt"), "same\n")?;
        fs::write(path_b.join("same.txt"), "same\n")?;
        fs::write(path_a.join("tracked.txt"), "a\n")?;
        fs::write(path_b.join("tracked.txt"), "b\n")?;

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.identical);
        assert_eq!(report.only_a, vec!["only_a.txt".to_owned()]);
        assert_eq!(report.only_b, vec!["only_b.txt".to_owned()]);
        assert_eq!(report.both_modified.len(), 2);
        assert_eq!(report.both_modified[0].path, "same.txt");
        assert!(report.both_modified[0].same_content);
        assert!(report.both_modified[0].note.is_none());
        assert_eq!(report.both_modified[1].path, "tracked.txt");
        assert!(!report.both_modified[1].same_content);
        assert!(report.both_modified[1].note.is_none());
        assert!(report
            .diff_text
            .contains("diff --git a/only_a.txt b/only_a.txt"));
        assert!(report.diff_text.contains("--- /dev/null"));
        assert!(report.diff_text.contains("+++ b/only_b.txt"));
        assert!(report.diff_text.contains("-a\n"));
        assert!(report.diff_text.contains("+b\n"));
        assert!(!report.diff_text.contains("same.txt"));
        Ok(())
    }

    #[test]
    fn different_bases_compare_final_file_states() -> Result<()> {
        let (repo, base_one) = init_repo(&[("shared.txt", "one\n")])?;
        fs::write(repo.0.join("shared.txt"), "two\n")?;
        let base_two = commit_all(&repo.0, "second base")?;
        let path_a = add_worktree(&repo, "wt-a", &base_one)?;
        let path_b = add_worktree(&repo, "wt-b", &base_two)?;
        let side_a = make_record("a", &path_a, Some(&base_one))?;
        let side_b = make_record("b", &path_b, Some(&base_two))?;
        fs::write(path_a.join("shared.txt"), "one-a\n")?;

        let (task_a, task_b, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.same_base);
        assert!(!report.identical);
        assert_eq!(task_a.head_commit.as_deref(), Some(base_one.as_str()));
        assert_eq!(task_b.head_commit.as_deref(), Some(base_two.as_str()));
        assert_eq!(report.only_a, vec!["shared.txt".to_owned()]);
        assert!(report.only_b.is_empty());
        assert!(report.both_modified.is_empty());
        assert!(report
            .diff_text
            .contains("diff --git a/shared.txt b/shared.txt"));
        assert!(report.diff_text.contains("-one-a\n"));
        assert!(report.diff_text.contains("+two\n"));
        Ok(())
    }

    #[test]
    fn committed_unstaged_untracked_and_deleted_changes_are_reported() -> Result<()> {
        let (repo, base) = init_repo(&[
            ("committed.txt", "c0\n"),
            ("unstaged.txt", "u0\n"),
            ("deleted.txt", "d0\n"),
        ])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;

        fs::write(path_a.join("committed.txt"), "c1\n")?;
        run_git(&path_a, &["add", "committed.txt"])?;
        run_git(
            &path_a,
            &["commit", "--no-gpg-sign", "-m", "committed change"],
        )?;
        fs::write(path_a.join("unstaged.txt"), "u1\n")?;
        fs::write(path_a.join("new.txt"), "new\n")?;
        fs::remove_file(path_a.join("deleted.txt"))?;

        let (task_a, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert_eq!(task_a.files_changed, 3);
        assert_eq!(task_a.insertions, 2);
        assert_eq!(task_a.deletions, 3);
        assert_eq!(task_a.untracked_files, 1);
        assert_eq!(
            report.only_a,
            vec![
                "committed.txt".to_owned(),
                "deleted.txt".to_owned(),
                "new.txt".to_owned(),
                "unstaged.txt".to_owned(),
            ]
        );
        assert!(report.only_b.is_empty());
        assert!(!report.identical);
        assert!(report.diff_text.contains("diff --git a/new.txt b/new.txt"));
        assert!(report.diff_text.contains("--- a/new.txt\n+++ /dev/null"));
        assert!(report
            .diff_text
            .contains("--- /dev/null\n+++ b/deleted.txt"));
        assert!(report.diff_text.contains("-c1\n"));
        assert!(report.diff_text.contains("+c0\n"));
        assert!(report.diff_text.contains("+d0\n"));
        Ok(())
    }

    #[test]
    fn binary_files_produce_summary() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        fs::write(path_a.join("data.bin"), [0u8, 1, 2, 3])?;
        fs::write(path_b.join("data.bin"), [0u8, 1, 2, 4])?;

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.identical);
        assert_eq!(report.both_modified.len(), 1);
        assert_eq!(report.both_modified[0].path, "data.bin");
        assert!(!report.both_modified[0].same_content);
        assert_eq!(
            report.both_modified[0].note.as_deref(),
            Some("binary file differs")
        );
        assert!(report
            .diff_text
            .contains("Binary files a/data.bin and b/data.bin differ\n"));
        Ok(())
    }

    #[test]
    fn sensitive_env_contents_are_never_read() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        fs::write(path_a.join(".env"), "SECRET_A=alpha\n")?;
        fs::write(path_b.join(".env"), "SECRET_B=beta\n")?;

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.identical);
        assert_eq!(report.both_modified.len(), 1);
        assert!(!report.both_modified[0].same_content);
        assert_eq!(
            report.both_modified[0].note.as_deref(),
            Some("sensitive file skipped")
        );
        assert!(report
            .diff_text
            .contains("[Skipped sensitive file: contents not read]\n"));
        assert!(!report.diff_text.contains("SECRET_A"));
        assert!(!report.diff_text.contains("SECRET_B"));
        Ok(())
    }

    #[test]
    fn symlinks_are_compared_without_following_targets() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        let outside_a = repo.0.join("outside-a.txt");
        let outside_b = repo.0.join("outside-b.txt");
        fs::write(&outside_a, "OUTSIDE_A_SECRET\n")?;
        fs::write(&outside_b, "OUTSIDE_B_SECRET\n")?;
        if let Err(error) = create_symlink(&outside_a, &path_a.join("link")) {
            if error.raw_os_error() == Some(1314) {
                return Ok(());
            }
            return Err(error.into());
        }
        create_symlink(&outside_b, &path_b.join("link"))?;

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.identical);
        assert!(report.only_a.is_empty());
        assert_eq!(report.both_modified.len(), 1);
        assert_eq!(report.both_modified[0].path, "link");
        assert!(!report.both_modified[0].same_content);
        assert_eq!(
            report.both_modified[0].note.as_deref(),
            Some("symlink target differs")
        );
        assert!(report.diff_text.contains("symlink target changed\n"));
        assert!(!report.diff_text.contains("OUTSIDE_A_SECRET"));
        assert!(!report.diff_text.contains("OUTSIDE_B_SECRET"));
        Ok(())
    }

    #[test]
    fn missing_worktree_is_reported_without_panicking() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &repo.0.join("missing-worktree"), Some(&base))?;
        fs::write(path_a.join("tracked.txt"), "changed\n")?;

        let (task_a, task_b, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(task_a.worktree_exists);
        assert!(!task_b.worktree_exists);
        assert!(task_b.head_commit.is_none());
        assert_eq!(task_b.files_changed, 0);
        assert_eq!(task_b.insertions, 0);
        assert_eq!(task_b.deletions, 0);
        assert_eq!(task_b.untracked_files, 0);
        assert!(report.same_base);
        assert!(!report.identical);
        assert_eq!(report.only_a, vec!["tracked.txt".to_owned()]);
        assert!(report.diff_text.contains("tracked.txt"));
        assert!(report.diff_text.contains("+++ /dev/null"));

        let missing_a = make_record("c", &repo.0.join("missing-a"), Some(&base))?;
        let missing_b = make_record("d", &repo.0.join("missing-b"), Some(&base))?;
        let (left, right, empty) = compare_worktrees(&missing_a, &missing_b, false)?;
        assert!(!left.worktree_exists && !right.worktree_exists);
        assert!(!empty.identical);
        assert!(empty.only_a.is_empty() && empty.only_b.is_empty());
        assert!(empty.diff_text.is_empty());
        Ok(())
    }

    #[test]
    fn stat_only_omits_diff_text() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        fs::write(path_a.join("tracked.txt"), "a\n")?;
        fs::write(path_b.join("tracked.txt"), "b\n")?;

        let (_, _, full) = compare_worktrees(&side_a, &side_b, false)?;
        let (_, _, stat) = compare_worktrees(&side_a, &side_b, true)?;
        assert!(!full.diff_text.is_empty());
        assert!(stat.diff_text.is_empty());
        assert!(!stat.truncated);
        assert_eq!(stat.identical, full.identical);
        assert_eq!(stat.only_a, full.only_a);
        assert_eq!(stat.only_b, full.only_b);
        assert_eq!(stat.both_modified, full.both_modified);
        Ok(())
    }

    #[test]
    fn files_differing_after_64_kib_are_not_falsely_identical() -> Result<()> {
        let (repo, base) = init_repo(&[("big.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        let prefix = "a\n".repeat(32 * 1024);
        let content_a = format!("{prefix}tail-a\n");
        let content_b = format!("{prefix}tail-b\n");
        assert_eq!(content_a.len(), content_b.len());
        assert!(content_a.len() > SINGLE_FILE_LIMIT);
        fs::write(path_a.join("big.txt"), &content_a)?;
        fs::write(path_b.join("big.txt"), &content_b)?;

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(!report.identical);
        assert_eq!(report.both_modified.len(), 1);
        assert!(!report.both_modified[0].same_content);
        assert_eq!(
            report.both_modified[0].note.as_deref(),
            Some("exceeds 64 KiB preview limit; full equality unchecked")
        );
        assert!(report.diff_text.contains("64 KiB"));
        assert!(!report.truncated);
        Ok(())
    }

    #[test]
    fn total_diff_limit_truncates_on_char_boundary() -> Result<()> {
        let (repo, base) = init_repo(&[("tracked.txt", "base\n")])?;
        let path_a = add_worktree(&repo, "wt-a", &base)?;
        let path_b = add_worktree(&repo, "wt-b", &base)?;
        let side_a = make_record("a", &path_a, Some(&base))?;
        let side_b = make_record("b", &path_b, Some(&base))?;
        let left = "界\n".repeat(16_000);
        let right = "漢\n".repeat(16_000);
        for name in ["one.txt", "two.txt", "three.txt"] {
            fs::write(path_a.join(name), &left)?;
            fs::write(path_b.join(name), &right)?;
        }

        let (_, _, report) = compare_worktrees(&side_a, &side_b, false)?;
        assert!(report.truncated);
        assert!(report.diff_text.len() <= TOTAL_DIFF_LIMIT);
        assert!(report.diff_text.ends_with("[Diff truncated at 256 KiB]\n"));
        assert!(report.diff_text.contains("diff --git a/one.txt b/one.txt"));
        assert!(!report.identical);
        Ok(())
    }
}

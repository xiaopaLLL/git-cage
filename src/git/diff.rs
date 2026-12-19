use super::{
    git_output, run_git,
    worktree::{is_hydrated_path, sensitive_file},
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fmt::Write,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub code: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskDiffView {
    pub summary: DiffSummary,
    pub stat_text: String,
    pub diff_text: String,
    /// Paths still needing a separate "??" row, not counted in summary.
    pub untracked: Vec<PathBuf>,
}

const SINGLE_FILE_LIMIT: usize = 64 * 1024;
const TOTAL_DIFF_LIMIT: usize = 256 * 1024;
const TRUNCATED: &str = "\n[Diff truncated at 256 KiB]\n";

#[derive(Debug, Clone, Default)]
pub struct DiffOptions<'a> {
    pub stat_only: bool,
    /// Fold untracked previews into the stat and patch. Line counts cover the
    /// first 64 KiB of each text file, even if the combined output is shorter.
    pub include_untracked: bool,
    /// Worktree-relative hydrated paths, applied only with include_untracked.
    pub excluded_paths: &'a [PathBuf],
}

pub fn task_diff(worktree_dir: &Path, base_commit: Option<&str>) -> Result<TaskDiffView> {
    task_diff_view(worktree_dir, base_commit, false)
}

pub fn task_diff_stat(worktree_dir: &Path, base_commit: Option<&str>) -> Result<TaskDiffView> {
    task_diff_view(worktree_dir, base_commit, true)
}

pub(crate) fn task_diff_view(
    worktree_dir: &Path,
    base_commit: Option<&str>,
    stat_only: bool,
) -> Result<TaskDiffView> {
    task_diff_with_options(
        worktree_dir,
        base_commit,
        DiffOptions {
            stat_only,
            ..Default::default()
        },
    )
}

pub fn task_diff_with_options(
    worktree_dir: &Path,
    base_commit: Option<&str>,
    options: DiffOptions<'_>,
) -> Result<TaskDiffView> {
    let base = base_commit.unwrap_or("HEAD");
    let mut args = vec!["--no-color"];
    let mut exclusions = Vec::new();
    if options.include_untracked {
        let root = fs::symlink_metadata(worktree_dir).context("Checking task worktree")?;
        ensure!(root.is_dir() && !is_link(&root), "Unsafe task worktree");
        args.push("--no-textconv");
        // Hydrated paths may already be staged. Apply the same literal exclusions
        // to Git's stat and patch, including directory prefixes.
        for path in options.excluded_paths {
            let path = path.strip_prefix(".").unwrap_or(path);
            let name = path.to_str().context("Invalid hydrated path")?;
            #[cfg(windows)]
            let name = name.replace('\\', "/");
            exclusions.push(format!(":(top,exclude,literal){name}"));
        }
    }
    args.extend(["--end-of-options", base, "--"]);
    args.extend(exclusions.iter().map(String::as_str));
    let mut stat_args = vec!["diff", "--stat"];
    if options.include_untracked {
        stat_args.push("--no-ext-diff");
    }
    stat_args.extend_from_slice(&args);
    let stat_text = run_git(worktree_dir, &stat_args)?;
    let mut view = TaskDiffView {
        summary: parse_stat(&stat_text)?,
        stat_text,
        ..Default::default()
    };
    if !options.stat_only {
        view.diff_text = bounded_diff(worktree_dir, &args)?;
    }
    let untracked = status_porcelain(worktree_dir)?
        .into_iter()
        .filter(|entry| entry.code == "??")
        .map(|entry| entry.path);
    if options.include_untracked {
        let paths = untracked.filter(|path| !is_hydrated_path(path, options.excluded_paths));
        include_files(worktree_dir, paths, options.stat_only, &mut view)?;
    } else {
        view.untracked = untracked.collect();
    }
    limit_output(&mut view, options.include_untracked);
    Ok(view)
}

fn limit_output(view: &mut TaskDiffView, include_stat: bool) {
    let stat_bytes = if include_stat && !view.stat_text.is_empty() {
        view.stat_text.len() + 1 // println! adds one newline.
    } else {
        0
    };
    if stat_bytes + view.diff_text.len() <= TOTAL_DIFF_LIMIT {
        return;
    }
    if stat_bytes + TRUNCATED.len() > TOTAL_DIFF_LIMIT {
        truncate(&mut view.stat_text, TOTAL_DIFF_LIMIT - 1);
        view.diff_text.clear();
    } else {
        truncate(&mut view.diff_text, TOTAL_DIFF_LIMIT - stat_bytes);
    }
}

fn truncate(text: &mut String, limit: usize) {
    let mut end = limit - TRUNCATED.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(TRUNCATED);
}

fn include_files(
    root: &Path,
    paths: impl Iterator<Item = PathBuf>,
    stat_only: bool,
    view: &mut TaskDiffView,
) -> Result<()> {
    let mut paths = paths.peekable();
    if paths.peek().is_none() {
        return Ok(());
    }
    // Replace Git's tracked-only footer with one combined total.
    view.stat_text
        .truncate(view.stat_text.rfind('\n').map_or(0, |i| i + 1));
    for path in paths {
        let file =
            preview(root, &path).with_context(|| format!("Inspecting {}", path.display()))?;
        view.summary.files_changed += 1;
        if let Preview::Text { lines, .. } = &file {
            view.summary.insertions += lines;
        }
        if view.stat_text.len() <= TOTAL_DIFF_LIMIT {
            let name = quoted_path("", &path);
            writeln!(view.stat_text, " {name} | {}", file.stat())?;
        }
        if !stat_only && view.diff_text.len() <= TOTAL_DIFF_LIMIT {
            file.write_patch(&path, &mut view.diff_text)?;
        }
    }
    let DiffSummary {
        files_changed,
        insertions,
        deletions,
    } = view.summary;
    let plural = |count| if count == 1 { "" } else { "s" };
    write!(
        view.stat_text,
        " {files_changed} file{} changed, {insertions} insertion{}(+), {deletions} deletion{}(-)",
        plural(files_changed),
        plural(insertions),
        plural(deletions)
    )?;
    Ok(())
}

enum Preview {
    Sensitive,
    Symlink,
    Other,
    Binary(u64),
    Text {
        lines: usize,
        text: String,
        truncated: bool,
        mode: &'static str,
    },
}

impl Preview {
    fn stat(&self) -> String {
        match self {
            Self::Sensitive => "sensitive (contents not read)".into(),
            Self::Symlink => "symlink (not followed)".into(),
            Self::Other => "non-regular file (skipped)".into(),
            Self::Binary(size) => format!("binary ({size} bytes)"),
            Self::Text {
                lines, truncated, ..
            } => {
                let notice = if *truncated {
                    " (truncated at 64 KiB)"
                } else {
                    ""
                };
                format!("+{lines}{notice}")
            }
        }
    }

    fn write_patch(&self, path: &Path, out: &mut String) -> Result<()> {
        let a = quoted_path("a/", path);
        let b = quoted_path("b/", path);
        writeln!(out, "diff --git {a} {b}")?;
        match self {
            Self::Sensitive => writeln!(out, "[Skipped sensitive file: contents not read]")?,
            Self::Symlink => writeln!(
                out,
                "new file mode 120000\n[Skipped symlink: target not read]"
            )?,
            Self::Other => writeln!(out, "[Skipped non-regular file]")?,
            Self::Binary(size) => {
                writeln!(out, "Binary files /dev/null and {b} differ ({size} bytes)")?
            }
            Self::Text {
                lines,
                text,
                mode,
                truncated,
            } => {
                writeln!(out, "new file mode {mode}")?;
                if !text.is_empty() {
                    writeln!(out, "--- /dev/null\n+++ {b}\n@@ -0,0 +1,{lines} @@")?;
                    for line in text.split_inclusive('\n') {
                        out.push('+');
                        out.push_str(line);
                    }
                    if !text.ends_with('\n') {
                        out.push('\n');
                        if !truncated {
                            out.push_str("\\ No newline at end of file\n");
                        }
                    }
                }
                if *truncated {
                    out.push_str("[File truncated at 64 KiB]\n");
                }
            }
        }
        Ok(())
    }
}

fn quoted_path(prefix: &str, path: &Path) -> String {
    #[cfg(windows)]
    let normalized = path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let path = Path::new(&normalized);
    if let Some(name) = path.to_str() {
        if !name.contains(['"', '\\']) && !name.chars().any(char::is_control) {
            return format!("{prefix}{name}");
        }
    }
    // Git uses C-style quoting and octal escapes for arbitrary filename bytes.
    let mut quoted = format!("\"{prefix}");
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            b'\t' => quoted.push_str("\\t"),
            b'\n' => quoted.push_str("\\n"),
            b'\r' => quoted.push_str("\\r"),
            b' '..=b'~' => quoted.push(char::from(byte)),
            _ => quoted.push_str(&format!("\\{byte:03o}")),
        }
    }
    quoted.push('"');
    quoted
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

fn preview(root: &Path, path: &Path) -> Result<Preview> {
    ensure!(
        path.file_name().is_some() && path.components().all(|c| matches!(c, Component::Normal(_))),
        "Invalid untracked path"
    );
    #[cfg(windows)]
    ensure!(
        !path.as_os_str().as_encoded_bytes().contains(&b':'),
        "Invalid drive or stream in untracked path"
    );
    let mut file = root.to_path_buf();
    for component in path.parent().context("Missing parent")?.components() {
        file.push(component);
        let meta = fs::symlink_metadata(&file).context("Checking untracked parent")?;
        ensure!(meta.is_dir() && !is_link(&meta), "Unsafe untracked parent");
    }
    file.push(path.file_name().context("Missing file name")?);
    let meta = fs::symlink_metadata(&file).context("Checking untracked file")?;
    if sensitive_file(path) {
        return Ok(Preview::Sensitive);
    }
    if is_link(&meta) {
        return Ok(Preview::Symlink);
    }
    if !meta.is_file() {
        return Ok(Preview::Other);
    }
    read_preview(&file, &meta)
}

fn read_preview(file: &Path, meta: &fs::Metadata) -> Result<Preview> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let reader = options.open(file).context("Opening untracked file")?;
    let opened = reader.metadata().context("Checking opened file")?;
    ensure!(
        opened.is_file() && !is_link(&opened),
        "Untracked file changed type"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            (opened.dev(), opened.ino()) == (meta.dev(), meta.ino()),
            "Untracked file replaced during inspection"
        );
    }
    let mut data = Vec::new();
    reader
        .take(SINGLE_FILE_LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .context("Reading untracked file")?;
    let truncated = data.len() > SINGLE_FILE_LIMIT;
    if data.contains(&0) {
        return Ok(Preview::Binary(meta.len()));
    }
    data.truncate(SINGLE_FILE_LIMIT);
    if let Err(error) = std::str::from_utf8(&data) {
        if !truncated || error.error_len().is_some() {
            return Ok(Preview::Binary(meta.len()));
        }
        // A valid multibyte character may straddle the sample boundary.
        data.truncate(error.valid_up_to());
    }
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    let text = String::from_utf8(data).context("Decoding untracked text")?;
    Ok(Preview::Text {
        lines: text.split_inclusive('\n').count(),
        text,
        truncated,
        mode: if executable { "100755" } else { "100644" },
    })
}

fn bounded_diff(dir: &Path, args: &[&str]) -> Result<String> {
    #[cfg(test)]
    super::tests::GIT_CALLS.set(super::tests::GIT_CALLS.get() + 1);
    let mut child = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args(["--no-optional-locks", "diff", "--no-ext-diff"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Starting git diff in {}", dir.display()))?;
    // Drop the pipe at the limit so a large patch is never buffered in full.
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .context("Missing git diff output")?
        .take(TOTAL_DIFF_LIMIT as u64 + 1)
        .read_to_end(&mut data);
    let status = child.wait().context("Waiting for git diff")?;
    read.context("Reading git diff")?;
    ensure!(
        status.success() || data.len() > TOTAL_DIFF_LIMIT,
        "git diff in {} failed ({status})",
        dir.display()
    );
    Ok(String::from_utf8_lossy(&data).into_owned())
}

pub fn status_porcelain(worktree_dir: &Path) -> Result<Vec<StatusEntry>> {
    // -z emits literal paths, with the rename destination before the source.
    let data = git_output(worktree_dir, &["status", "--porcelain=v1", "-z", "-uall"])?;
    let mut fields = data.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            break;
        }
        ensure!(
            field.len() > 3 && field[2] == b' ',
            "Invalid Git status record"
        );
        let code = std::str::from_utf8(&field[..2]).context("Invalid status code")?;
        if code.contains(['R', 'C']) {
            fields.next().context("Missing rename source")?;
        }
        entries.push(StatusEntry {
            code: code.into(),
            path: literal_path(&field[3..])?,
        });
    }
    Ok(entries)
}

pub(crate) fn literal_path(bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    Ok(PathBuf::from(
        std::str::from_utf8(bytes).context("Invalid Git path")?,
    ))
}

pub fn changed_files_since(worktree_dir: &Path, base_ref: Option<&str>) -> Result<Vec<PathBuf>> {
    let status = git_output(
        worktree_dir,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "-uall",
        ],
    )?;
    changed_files_from_status(worktree_dir, base_ref, &status)
}

pub(super) fn changed_files_from_status(
    worktree_dir: &Path,
    base_ref: Option<&str>,
    status: &[u8],
) -> Result<Vec<PathBuf>> {
    let mut paths = BTreeSet::new();
    let mut head = None;
    let mut fields = status.split(|&b| b == 0);
    while let Some(entry) = fields.next() {
        if entry.is_empty() {
            break;
        }
        if let Some(oid) = entry.strip_prefix(b"# branch.oid ") {
            head = Some(oid);
            continue;
        }
        // Porcelain v2 -z keeps the destination in the record and the source
        // in the following field. Only split the fixed prefix of each record.
        let columns = match entry {
            [b'#', b' ', ..] => continue,
            [b'?', b' ', ..] => 2,
            [b'1', b' ', ..] => 9,
            [b'2', b' ', ..] => {
                fields
                    .next()
                    .filter(|s| !s.is_empty())
                    .context("Missing rename source")?;
                10
            }
            [b'u', b' ', ..] => 11,
            _ => anyhow::bail!("Invalid Git status record"),
        };
        let path = entry
            .splitn(columns, |&b| b == b' ')
            .nth(columns - 1)
            .filter(|s| !s.is_empty())
            .context("Missing Git status path")?;
        paths.insert(literal_path(path)?);
    }
    if let Some(base) =
        base_ref.filter(|base| head != Some(base.as_bytes()) || *base == "(initial)")
    {
        let range = format!("{base}...HEAD");
        let data = git_output(
            worktree_dir,
            &[
                "diff",
                "--name-only",
                "-z",
                "--end-of-options",
                &range,
                "--",
            ],
        )?;
        for field in data.split(|&b| b == 0).filter(|path| !path.is_empty()) {
            paths.insert(literal_path(field)?);
        }
    }
    Ok(paths.into_iter().collect())
}

pub fn diff_summary(worktree_dir: &Path) -> Result<DiffSummary> {
    parse_shortstat(&run_git(
        worktree_dir,
        &["diff", "--shortstat", "--end-of-options", "--"],
    )?)
}

fn parse_stat(output: &str) -> Result<DiffSummary> {
    parse_shortstat(output.trim_end().lines().next_back().unwrap_or_default())
}

fn parse_shortstat(output: &str) -> Result<DiffSummary> {
    let mut summary = DiffSummary::default();
    for part in output.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (count, label) = part.split_once(' ').context("Invalid Git shortstat")?;
        let count = count.parse().context("Invalid Git shortstat count")?;
        if label.starts_with("file") {
            summary.files_changed = count;
        } else if label.starts_with("insertion") {
            summary.insertions = count;
        } else if label.starts_with("deletion") {
            summary.deletions = count;
        } else {
            anyhow::bail!("Unknown Git shortstat field {label}");
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{TempRepo, GIT_CALLS};
    use std::fs;

    // Seed isolated checkouts with a ready-made index, including staged changes
    // when HEAD is moved back one commit. No staging commands are needed.
    fn checkout(repo: &TempRepo, commits: &[&str], staged: bool) -> Result<PathBuf> {
        use std::io::Write;
        let mut child = Command::new("git")
            .current_dir(&repo.0)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("Missing fast-import stdin")?;
        for changes in commits {
            writeln!(input, "commit refs/heads/fixture\ncommitter Test <test@example.invalid> 1234567890 +0000\ndata 4\ntest\n{changes}\n")?;
        }
        drop(input);
        ensure!(child.wait()?.success(), "Seeding diff test history failed");
        run_git(
            &repo.0,
            &["worktree", "add", "--detach", "checkout", "fixture"],
        )?;
        let dir = repo.0.join("checkout");
        if staged {
            run_git(&dir, &["update-ref", "HEAD", "HEAD^"])?;
        }
        Ok(dir)
    }

    #[test]
    fn task_diff_combines_commits_index_worktree_and_untracked() -> Result<()> {
        let repo = TempRepo::new()?;
        let dir = &checkout(
            &repo,
            &[
                "M 100644 inline tracked\ndata 4\nold\n",
                "M 100644 inline committed\ndata 17\ncommitted change\n",
                "M 100644 inline staged\ndata 13\nindex change\n",
            ],
            true,
        )?;
        let base = run_git(dir, &["rev-parse", "HEAD^"])?;
        fs::write(dir.join("tracked"), "new\n")?;
        fs::write(dir.join("new file"), "untracked\n")?;

        GIT_CALLS.set(0);
        let view = task_diff(dir, Some(&base))?;
        assert_eq!(GIT_CALLS.get(), 3);
        GIT_CALLS.set(0);
        let stat = task_diff_stat(dir, Some(&base))?;
        assert_eq!(GIT_CALLS.get(), 2);
        assert_eq!(stat.summary, view.summary);
        assert_eq!(stat.stat_text, view.stat_text);
        assert_eq!(stat.untracked, view.untracked);
        assert!(stat.diff_text.is_empty());
        GIT_CALLS.set(0);
        assert_eq!(
            changed_files_since(dir, Some(&base))?,
            ["committed", "new file", "staged", "tracked"].map(PathBuf::from)
        );
        assert_eq!(GIT_CALLS.get(), 2);
        assert_eq!(
            view.summary,
            DiffSummary {
                files_changed: 3,
                insertions: 3,
                deletions: 1
            }
        );
        for file in ["committed", "staged", "tracked"] {
            assert!(view.stat_text.contains(file));
        }
        for line in ["+committed change", "+index change", "-old", "+new"] {
            assert!(view.diff_text.lines().any(|l| l == line));
        }
        assert_eq!(view.untracked, [PathBuf::from("new file")]);
        let options = DiffOptions {
            include_untracked: true,
            ..Default::default()
        };
        let full = task_diff_with_options(dir, Some(&base), options.clone())?;
        let stat = task_diff_with_options(
            dir,
            Some(&base),
            DiffOptions {
                stat_only: true,
                ..options
            },
        )?;
        assert_eq!(
            full.summary,
            DiffSummary {
                files_changed: 4,
                insertions: 4,
                deletions: 1
            }
        );
        assert_eq!(stat.summary, full.summary);
        assert_eq!(stat.stat_text, full.stat_text);
        assert!(full.diff_text.starts_with(&view.diff_text));
        assert!(full.diff_text.ends_with("+untracked\n"));
        assert!(stat.diff_text.is_empty() && stat.untracked.is_empty());
        let filtered = task_diff_with_options(
            dir,
            Some(&base),
            DiffOptions {
                include_untracked: true,
                excluded_paths: &["staged".into(), "new file".into()],
                ..Default::default()
            },
        )?;
        assert_eq!(filtered.summary.files_changed, 2);
        assert!(!filtered.diff_text.contains("index change"));
        assert!(!filtered.diff_text.contains("+untracked"));
        // Without a revision, git diff compares against the index.
        assert_eq!(diff_summary(dir)?.files_changed, 1);
        let head = task_diff(dir, None)?;
        assert_eq!(head.summary.files_changed, 2);
        assert!(!head.diff_text.contains("committed change"));

        fs::write(dir.join("tracked"), "界".repeat(100_000))?;
        let large = task_diff(dir, None)?;
        assert_eq!(large.summary, task_diff_view(dir, None, true)?.summary);
        assert!(large.diff_text.len() <= 256 * 1024);
        assert!(large.diff_text.contains("truncated"));
        Ok(())
    }

    #[test]
    fn untracked_text_handles_empty_unicode_modes_and_missing_newlines() -> Result<()> {
        let repo = TempRepo::new()?;
        let dir = &checkout(&repo, &["deleteall"], false)?;
        fs::write(dir.join("empty"), "")?;
        fs::write(dir.join("-你好 file"), "第一行\n第二行")?;
        let view = task_diff_with_options(
            dir,
            None,
            DiffOptions {
                include_untracked: true,
                ..Default::default()
            },
        )?;
        assert_eq!(view.summary.files_changed, 2);
        assert_eq!(view.summary.insertions, 2);
        assert_eq!(
            view.diff_text,
            concat!(
                "diff --git a/-你好 file b/-你好 file\nnew file mode 100644\n",
                "--- /dev/null\n+++ b/-你好 file\n@@ -0,0 +1,2 @@\n",
                "+第一行\n+第二行\n\\ No newline at end of file\n",
                "diff --git a/empty b/empty\nnew file mode 100644\n"
            )
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = Path::new("a\"b\tc");
            fs::write(dir.join(path), "script\n")?;
            fs::set_permissions(dir.join(path), fs::Permissions::from_mode(0o755))?;
            let mut patch = String::new();
            preview(dir, path)?.write_patch(path, &mut patch)?;
            assert!(patch.starts_with(
                "diff --git \"a/a\\\"b\\tc\" \"b/a\\\"b\\tc\"\nnew file mode 100755\n"
            ));
        }
        Ok(())
    }

    #[test]
    fn preview_rejects_unsafe_components_and_never_reads_links() -> Result<()> {
        let repo = TempRepo::new()?;
        let root = repo.0.join("root");
        fs::create_dir(&root)?;
        let outside = repo.0.join("outside");
        fs::write(&outside, "not for display")?;
        assert!(preview(&root, &outside).is_err());
        assert!(preview(&root, &Path::new("..").join("outside")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link"))?;
            std::os::unix::fs::symlink(&repo.0, root.join("dir"))?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            if let Err(error) = symlink_file(&outside, root.join("link")) {
                if error.raw_os_error() == Some(1314) {
                    eprintln!("Skipping link assertions: Windows symlink privilege unavailable");
                    return Ok(());
                }
                return Err(error.into());
            }
            symlink_dir(&repo.0, root.join("dir"))?;
        }
        assert!(matches!(
            preview(&root, Path::new("link"))?,
            Preview::Symlink
        ));
        assert!(preview(&root, &Path::new("dir").join("outside")).is_err());
        Ok(())
    }

    #[test]
    fn preview_distinguishes_incomplete_utf8_from_binary() -> Result<()> {
        let repo = TempRepo::new()?;
        let path = Path::new("sample");
        fs::write(repo.0.join(path), [0xff, 0xfe])?;
        assert!(matches!(preview(&repo.0, path)?, Preview::Binary(2)));
        fs::write(repo.0.join(path), [0xe7, 0x95])?;
        assert!(matches!(preview(&repo.0, path)?, Preview::Binary(2)));
        fs::write(repo.0.join(path), "界".repeat(22000))?;
        assert!(
            matches!(preview(&repo.0, path)?, Preview::Text { truncated: true, text, .. }
            if text.len() == SINGLE_FILE_LIMIT - 1 && text.ends_with('界'))
        );
        Ok(())
    }

    #[test]
    fn shortstat_handles_missing_counts() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(diff_summary(&repo.0)?, DiffSummary::default());
        assert_eq!(parse_stat("")?, DiffSummary::default());
        for (tail, files_changed, insertions, deletions) in [
            ("1 file changed, 1 insertion(+)", 1, 1, 0),
            ("1 file changed, 1 deletion(-)", 1, 0, 1),
            (
                "3 files changed, 2 insertions(+), 17 deletions(-)",
                3,
                2,
                17,
            ),
            (
                "10000 files changed, 1234567 insertions(+)",
                10000,
                1234567,
                0,
            ),
        ] {
            assert_eq!(
                parse_stat(&format!(" file, with spaces | 1 +\n {tail}\n"))?,
                DiffSummary {
                    files_changed,
                    insertions,
                    deletions
                }
            );
        }
        assert_eq!(
            parse_shortstat(" 1 file changed, 2 deletions(-)")?,
            DiffSummary {
                files_changed: 1,
                insertions: 0,
                deletions: 2
            }
        );
        assert_eq!(
            parse_shortstat("2 files changed, 1 insertion(+), 4 deletions(-)")?.insertions,
            1
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn committed_paths_keep_literal_bytes_and_legacy_scans_ignore_commits() -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let repo = TempRepo::new()?;
        let dir = &checkout(
            &repo,
            &["deleteall", "M 100644 inline \"z\\n\\377\"\ndata 4\ndata"],
            false,
        )?;
        let base = run_git(dir, &["rev-parse", "HEAD^"])?;
        let name = PathBuf::from(std::ffi::OsStr::from_bytes(b"z\n\xff"));
        fs::write(dir.join("a"), "new")?;
        assert_eq!(changed_files_since(dir, None)?, [PathBuf::from("a")]);
        assert_eq!(
            changed_files_since(dir, Some(&base))?,
            [PathBuf::from("a"), name]
        );
        Ok(())
    }

    #[test]
    fn rename_uses_literal_destination() -> Result<()> {
        let repo = TempRepo::new()?;
        #[cfg(unix)]
        let dest = "new -> \"name\"";
        #[cfg(not(unix))]
        let dest = "new name";
        let dir = &checkout(
            &repo,
            &[
                "M 100644 inline old\ndata 7\ncontent",
                &format!("R old {dest:?}"),
            ],
            true,
        )?;
        assert_eq!(changed_files_since(dir, None)?, [PathBuf::from(dest)]);
        let base = run_git(dir, &["rev-parse", "HEAD"])?;
        GIT_CALLS.set(0);
        assert_eq!(
            changed_files_since(dir, Some(&base))?,
            [PathBuf::from(dest)]
        );
        assert_eq!(GIT_CALLS.get(), 1);
        Ok(())
    }

    #[test]
    fn unmerged_and_copy_records_preserve_literal_names() -> Result<()> {
        let repo = TempRepo::new()?;
        let status = b"# branch.oid abc\0\
            u UU N... 1 2 3 4 a b c  conflict path\0\
            2 C. N... 1 2 3 a b C100 dest\0? source\0? extra file\0";
        assert_eq!(
            changed_files_from_status(&repo.0, None, status)?,
            [" conflict path", "dest", "extra file"].map(PathBuf::from)
        );
        Ok(())
    }
}

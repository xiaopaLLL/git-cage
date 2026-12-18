use super::*;
use super::{accept::sensitive_file, locks::lock_path, store::metadata_dir};
use crate::event::VerifyOutcome;
use crate::git::{discover, tests::TempRepo};
use std::io::Write;

#[test]
fn legacy_metadata_records_results_and_clears_stale_checks() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    record_task_running_exit(&ctx, "task", 1, false)?;
    record_task_verify(&ctx, "task", VerifyOutcome::Pending)?;
    assert!(load_metadata(&ctx, "task")?.is_none());
    fs::create_dir_all(metadata_dir(&ctx)?)?;
    fs::write(
        metadata_path(&ctx, "task")?,
        br#"{
            "id":"task","branch":"cage/task","path":"task","port":4000,
            "agent":null,"base_commit":null,"hydrated_copies":[],"hydrated_symlinks":["assets"]
        }"#,
    )?;
    let record = || load_metadata(&ctx, "task")?.context("Missing record");
    assert_eq!(record()?.last_exit_code, None);
    assert_eq!(record()?.last_verify, None);
    let failed = VerifyOutcome::Failed {
        exit_code: 5,
        output: "check".into(),
    };
    record_task_running_exit(&ctx, "task", 0, false)?;
    record_task_verify(&ctx, "task", failed.clone())?;
    assert_eq!(record()?.last_exit_code, Some(0));
    assert_eq!(record()?.last_verify, Some(failed));
    record_task_running_exit(&ctx, "task", 7, false)?;
    assert_eq!(record()?.last_exit_code, Some(7));
    assert_eq!(record()?.last_verify, None);
    assert_eq!(record()?.hydrated_symlinks, [PathBuf::from("assets")]);
    Ok(())
}

#[test]
fn activity_probe_neither_creates_nor_holds_a_lock() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    assert!(!is_task_active(&ctx, "task")?);
    assert!(!lock_path(&ctx, "task")?.exists());
    let lease = acquire_task_lease(&ctx, "task")?;
    assert!(is_task_active(&ctx, "task")?);
    drop(lease);
    assert!(!is_task_active(&ctx, "task")?);
    acquire_task_lease(&ctx, "task")?;
    Ok(())
}

#[test]
fn logs_append_trim_and_truncate_in_place() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    assert!(read_log(&ctx, "task")?.is_none());
    assert!(open_log_writer(&ctx, "../task", 10, false).is_err());
    let open = |cap, append| open_log_writer(&ctx, "task", cap, append);
    let log = || read_log(&ctx, "task")?.context("Missing log");
    open(10, false)?.write_all(b"abc")?;
    open(10, true)?.write_all(b"def")?;
    assert_eq!(log()?, b"abcdef");
    let mut writer = open(5, true)?;
    assert_eq!(log()?, b"bcdef");
    writer.write_all(b"gh")?;
    assert_eq!(log()?, b"defgh");
    writer.write_all(b"12345\xff")?;
    assert_eq!(log()?, b"2345\xff");
    drop(writer);
    open(10, false)?.write_all(b"x")?;
    assert_eq!(log()?, b"x");
    open(0, true)?.write_all(b"discard")?;
    assert!(log()?.is_empty());
    let mut writer = open(100_000, false)?;
    let data: Vec<_> = (0..100_000).map(|i| (i % 251) as u8).collect();
    writer.write_all(&data)?;
    writer.write_all(b"!")?;
    assert_eq!(log()?, [&data[1..], b"!"].concat());
    Ok(())
}

#[cfg(unix)]
#[test]
fn private_logs_refuse_symlinks_at_every_level() -> Result<()> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let logs = ctx.cage_dir.join("logs");
    let path = log_path(&ctx, "task")?;
    let target = repo.0.join("target");
    fs::create_dir(&target)?;
    for link in [&ctx.cage_dir, &logs, &path] {
        symlink(&target, link)?;
        assert!(open_log_writer(&ctx, "task", 10, false).is_err());
        assert!(read_log(&ctx, "task").is_err());
        fs::remove_file(link)?;
        if link != &path {
            fs::create_dir(link)?;
        }
    }
    open_log_writer(&ctx, "task", 10, false)?;
    assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[test]
fn sensitive_file_blocks_credentials_but_allows_exact_env_templates() -> Result<()> {
    let repo = TempRepo::new()?;
    for name in [
        ".env",
        ".env.local",
        ".env.production",
        ".ENV.custom",
        ".env.example.local",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        ".npmrc",
        ".pypirc",
        "credentials.json",
        "server.PEM",
        "private.key",
        "certificate.p12",
        "backup.pfx",
    ] {
        assert!(sensitive_file(&repo.0.join(name)), "{name}");
    }
    for name in [".env.example", ".ENV.Sample", ".env.TEMPLATE", "readme.md"] {
        assert!(!sensitive_file(&repo.0.join(name)), "{name}");
    }
    Ok(())
}

#[test]
fn cleanup_preserves_metadata_and_locks_created_after_the_snapshot() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let metadata = ctx.cage_dir.join("meta");
    let locks = ctx.cage_dir.join("locks");
    fs::create_dir_all(&metadata)?;
    fs::create_dir_all(&locks)?;
    fs::write(metadata.join("old.json"), "old")?;
    fs::write(locks.join("old.lock"), "")?;
    open_log_writer(&ctx, "old", 10, false)?.write_all(b"old")?;
    let cleaned = BTreeSet::from(["old".to_owned()]);
    fs::write(metadata.join("new.json"), "new")?;
    fs::write(locks.join("new.lock"), "")?;
    open_log_writer(&ctx, "new", 10, false)?.write_all(b"new")?;
    remove_task_files(&ctx, cleaned.iter().map(String::as_str))?;
    cleanup_control_files(&ctx, "old")?;
    assert!(!metadata.join("old.json").exists());
    assert!(!locks.join("old.lock").exists());
    assert!(read_log(&ctx, "old")?.is_none());
    assert_eq!(read_log(&ctx, "new")?.unwrap(), b"new");
    assert_eq!(fs::read(metadata.join("new.json"))?, b"new");
    assert!(locks.join("new.lock").exists());
    Ok(())
}

#[test]
fn reserved_device_names_and_stems_are_safe_task_ids() -> Result<()> {
    let _repo = TempRepo::new()?;
    for (raw, expected) in [
        ("CON", "task-con"),
        ("nul", "task-nul"),
        ("aux", "task-aux"),
        ("prn", "task-prn"),
        ("com1", "task-com1"),
        ("COM9", "task-com9"),
        ("lpt1", "task-lpt1"),
        ("com1.txt", "task-com1txt"),
        ("NUL.env", "task-nulenv"),
        ("LPT9.backup.txt", "task-lpt9backuptxt"),
        ("co!n", "task-con"),
        ("com10", "com10"),
        ("lpt0", "lpt0"),
    ] {
        let id = sanitize_id(raw);
        assert_eq!(id, expected, "{raw}");
        validate_id(&id)?;
    }
    Ok(())
}

#[test]
fn transient_windows_io_error_matches_sharing_and_access_denied() {
    assert!(is_transient_windows_io_error(Some(5)));
    assert!(is_transient_windows_io_error(Some(32)));
    assert!(!is_transient_windows_io_error(Some(2)));
    assert!(!is_transient_windows_io_error(Some(87)));
    assert!(!is_transient_windows_io_error(None));
}

#[test]
fn last_error_sanitizes_utf8_and_clears_running_verify() -> Result<()> {
    let sanitized = store::sanitize_error_message("  first\r\nsecond\n\nthird  ");
    assert_eq!(sanitized, "first second third");
    let long = "界".repeat(600);
    let truncated = store::sanitize_error_message(&long);
    assert_eq!(truncated.chars().count(), 512);
    assert_eq!(truncated, "界".repeat(512));

    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    fs::create_dir_all(metadata_dir(&ctx)?)?;
    fs::write(
        metadata_path(&ctx, "err")?,
        br#"{
            "id":"err","branch":"cage/err","path":"err","port":4000,
            "agent":null,"base_commit":null,"hydrated_copies":[],"hydrated_symlinks":[]
        }"#,
    )?;
    let record = || load_metadata(&ctx, "err")?.context("Missing record");
    assert_eq!(record()?.last_error, None);
    record_task_running_exit(&ctx, "err", 0, true)?;
    assert_eq!(record()?.last_verify, Some(VerifyOutcome::Running));
    record_task_error(&ctx, "err", "worker\r\nfailed")?;
    assert_eq!(record()?.last_error.as_deref(), Some("worker failed"));
    assert_eq!(record()?.last_verify, None);
    record_task_killed(&ctx, "err")?;
    assert_eq!(record()?.last_error, None);
    record_task_error(&ctx, "err", "second error")?;
    mark_task_started(&ctx, "err", "generic".into(), None, None)?;
    assert_eq!(record()?.last_error, None);
    Ok(())
}

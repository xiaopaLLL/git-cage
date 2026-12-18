use super::{check_directory, validate_id, RepoContext};
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

pub fn log_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("logs");
    check_directory(&dir)?;
    let path = dir.join(format!("{id}.log"));
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        result => {
            let meta = result.with_context(|| format!("Checking log {}", path.display()))?;
            ensure!(
                !meta.is_symlink(),
                "Refusing log symlink {}",
                path.display()
            );
            ensure!(
                meta.is_file(),
                "Expected a regular log file {}",
                path.display()
            );
        }
    }
    Ok(path)
}

pub fn read_log(ctx: &RepoContext, id: &str) -> Result<Option<Vec<u8>>> {
    let path = log_path(ctx, id)?;
    match fs::read(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        result => result
            .map(Some)
            .with_context(|| format!("Reading log {}", path.display())),
    }
}

pub struct TaskLogWriter {
    file: File,
    size: u64,
    max_bytes: u64,
    compactions: u64,
}

pub fn open_log_writer(
    ctx: &RepoContext,
    id: &str,
    max_bytes: u64,
    append: bool,
) -> Result<TaskLogWriter> {
    let path = log_path(ctx, id)?;
    fs::create_dir_all(path.parent().context("Missing logs directory")?)
        .context("Creating task logs directory")?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .truncate(!append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("Opening log {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // OpenOptions::mode only applies when creating a file.
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .context("Restricting task log permissions")?;
    }
    let size = file
        .seek(SeekFrom::End(0))
        .context("Seeking to end of task log")?;
    let mut writer = TaskLogWriter {
        file,
        size,
        max_bytes,
        compactions: 0,
    };
    if size > max_bytes {
        writer
            .replace_tail(max_bytes, &[])
            .context("Trimming existing task log")?;
    }
    Ok(writer)
}

impl TaskLogWriter {
    #[cfg(test)]
    pub(crate) fn compactions(&self) -> u64 {
        self.compactions
    }

    fn replace_tail(&mut self, keep: u64, bytes: &[u8]) -> io::Result<()> {
        // Copy forward in bounded chunks so overlapping ranges and large caps are safe.
        let skip = self.size - keep;
        let mut copied = 0;
        let mut buf = [0; 64 * 1024];
        while copied < keep {
            let n = (keep - copied).min(buf.len() as u64) as usize;
            self.file.seek(SeekFrom::Start(skip + copied))?;
            self.file.read_exact(&mut buf[..n])?;
            self.file.seek(SeekFrom::Start(copied))?;
            self.file.write_all(&buf[..n])?;
            copied += n as u64;
        }
        self.file.seek(SeekFrom::Start(keep))?;
        self.file.write_all(bytes)?;
        self.size = keep + bytes.len() as u64;
        self.file.set_len(self.size)?;
        self.compactions += 1;
        Ok(())
    }
}

impl Write for TaskLogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = bytes.len() as u64;
        if self.max_bytes == 0 {
            return Ok(bytes.len());
        }
        if len <= self.max_bytes - self.size {
            self.file.write_all(bytes)?;
            self.size += len;
        } else if len >= self.max_bytes {
            self.replace_tail(0, &bytes[bytes.len() - self.max_bytes as usize..])?;
        } else {
            // High-watermark compaction shrinks to max_bytes/2 total so writes stay amortized O(N).
            let keep = (self.max_bytes / 2).saturating_sub(len).min(self.size);
            self.replace_tail(keep, bytes)?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

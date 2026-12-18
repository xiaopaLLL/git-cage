//! Incremental, bounded-log aware file tailing primitives.

use anyhow::{Context, Result};
use std::{
    fs::File,
    hash::{DefaultHasher, Hasher},
    io::{ErrorKind, Read, Seek, SeekFrom},
    path::Path,
    time::SystemTime,
};

const FINGERPRINT_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogUpdate {
    Unchanged,
    Missing,
    Appended(Vec<u8>),
    Reset(Vec<u8>),
}

#[derive(Default)]
pub struct LogTracker {
    offset: u64,
    prefix: Vec<u8>,
    tail: Vec<u8>,
    modified: Option<SystemTime>,
    digest: DefaultHasher,
}

impl LogTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_content(content: &[u8]) -> Self {
        let mut tracker = Self::new();
        tracker.append(content);
        tracker
    }

    pub fn read_existing(path: &Path) -> Result<(Self, Vec<u8>)> {
        let mut tracker = Self::new();
        let content = match tracker.poll(path)? {
            LogUpdate::Appended(bytes) | LogUpdate::Reset(bytes) => bytes,
            LogUpdate::Missing | LogUpdate::Unchanged => Vec::new(),
        };
        Ok((tracker, content))
    }

    pub fn at_end(path: &Path) -> Result<Self> {
        Self::read_existing(path).map(|(tracker, _)| tracker)
    }

    fn append(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.prefix.len() < FINGERPRINT_LEN {
            let take = (FINGERPRINT_LEN - self.prefix.len()).min(bytes.len());
            self.prefix.extend_from_slice(&bytes[..take]);
        }
        self.digest.write(bytes);
        let take = bytes.len().min(FINGERPRINT_LEN);
        let discard = (self.tail.len() + take).saturating_sub(FINGERPRINT_LEN);
        self.tail.drain(..discard);
        self.tail.extend_from_slice(&bytes[bytes.len() - take..]);
        self.offset += bytes.len() as u64;
    }

    fn mismatch(&self, file: &mut File, size: u64) -> Result<bool> {
        if size < self.offset {
            return Ok(true);
        }
        let mut buf = [0u8; FINGERPRINT_LEN];
        for (start, expected) in [
            (0, &self.prefix),
            (self.offset - self.tail.len() as u64, &self.tail),
        ] {
            if expected.is_empty() {
                continue;
            }
            file.seek(SeekFrom::Start(start))
                .context("Seeking task log fingerprint")?;
            let current = &mut buf[..expected.len()];
            match file.read_exact(current) {
                Ok(()) if current == expected.as_slice() => {}
                Ok(()) => return Ok(true),
                Err(err) if err.kind() == ErrorKind::UnexpectedEof => return Ok(true),
                Err(err) => return Err(err).context("Reading task log fingerprint"),
            }
        }
        Ok(false)
    }

    fn digest_changed(&self, file: &mut File) -> Result<bool> {
        file.rewind().context("Rewinding task log")?;
        let mut remaining = file.take(self.offset);
        let mut digest = DefaultHasher::new();
        let mut buf = [0; 16 * 1024];
        loop {
            let n = remaining
                .read(&mut buf)
                .context("Checking task log digest")?;
            if n == 0 {
                return Ok(remaining.limit() != 0 || digest.finish() != self.digest.finish());
            }
            digest.write(&buf[..n]);
        }
    }

    pub fn poll(&mut self, path: &Path) -> Result<LogUpdate> {
        let mut file = match File::open(path) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if self.offset > 0 {
                    *self = Self::new();
                    return Ok(LogUpdate::Reset(Vec::new()));
                }
                return Ok(LogUpdate::Missing);
            }
            result => result.with_context(|| format!("Opening {}", path.display()))?,
        };
        let metadata = file
            .metadata()
            .with_context(|| format!("Reading metadata for {}", path.display()))?;
        let size = metadata.len();
        let modified = metadata.modified().ok();
        // A rollover can regrow past the old offset between polls. When both
        // samples are identical, verify the old content before treating growth as an append.
        let ambiguous = self.offset > 2 * FINGERPRINT_LEN as u64
            && ((size == self.offset && modified != self.modified)
                || (size > self.offset && self.prefix == self.tail));
        if self.mismatch(&mut file, size)? || (ambiguous && self.digest_changed(&mut file)?) {
            file.rewind().context("Rewinding task log")?;
            let mut content = Vec::new();
            file.read_to_end(&mut content)
                .context("Replaying task log")?;
            *self = Self::from_content(&content);
            self.modified = modified;
            return Ok(LogUpdate::Reset(content));
        }
        self.modified = modified;
        if size == self.offset {
            return Ok(LogUpdate::Unchanged);
        }
        file.seek(SeekFrom::Start(self.offset))
            .context("Seeking task log")?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .context("Reading task log update")?;
        if bytes.is_empty() {
            return Ok(LogUpdate::Unchanged);
        }
        self.append(&bytes);
        Ok(LogUpdate::Appended(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;
    use std::{fs, io::Write};

    #[test]
    fn detects_append_truncation_and_in_place_rollover() -> Result<()> {
        let repo = TempRepo::new()?;
        let path = repo.0.join("task.log");
        let (mut tracker, content) = LogTracker::read_existing(&path)?;
        assert!(content.is_empty());
        assert_eq!(tracker.poll(&path)?, LogUpdate::Missing);
        fs::write(&path, b"abcdef")?;
        assert_eq!(
            tracker.poll(&path)?,
            LogUpdate::Appended(b"abcdef".to_vec())
        );
        fs::OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"gh")?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Appended(b"gh".to_vec()));
        assert_eq!(tracker.poll(&path)?, LogUpdate::Unchanged);
        fs::write(&path, b"zz")?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Reset(b"zz".to_vec()));
        // Same-size in-place rollover shifts content without changing length.
        let capped = b"0123456789abcdef";
        fs::write(&path, capped)?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Reset(capped.to_vec()));
        let rolled = b"456789abcdefNEW!";
        fs::write(&path, rolled)?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Reset(rolled.to_vec()));
        fs::remove_file(&path)?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Reset(Vec::new()));
        Ok(())
    }

    #[test]
    fn same_edges_do_not_hide_a_changed_middle() -> Result<()> {
        let repo = TempRepo::new()?;
        let path = repo.0.join("repeat.log");
        let mut content = vec![b'a'; 4096];
        fs::write(&path, &content)?;
        let mut tracker = LogTracker::at_end(&path)?;
        content[2048] = b'b';
        fs::write(&path, &content)?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1234567890))?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Reset(content));
        assert_eq!(tracker.poll(&path)?, LogUpdate::Unchanged);
        Ok(())
    }

    #[test]
    fn at_end_skips_existing_bytes_and_tracks_later_appends() -> Result<()> {
        let repo = TempRepo::new()?;
        let path = repo.0.join("task.log");
        fs::write(&path, b"existing")?;
        let mut tracker = LogTracker::at_end(&path)?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Unchanged);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"+new")?;
        assert_eq!(tracker.poll(&path)?, LogUpdate::Appended(b"+new".to_vec()));
        Ok(())
    }
}

//! Cross-worktree real-time file conflict radar.

use crate::{
    event::{AppEvent, ConflictSnapshot, TaskId},
    git::{diff::changed_files_since, map_worktrees},
};
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConflictTarget {
    pub excluded_paths: Vec<PathBuf>,
    pub id: TaskId,
    pub path: PathBuf,
    pub base_commit: Option<String>,
}

pub fn scan_worktrees(worktrees: &[ConflictTarget]) -> ConflictSnapshot {
    let mut snapshot = ConflictSnapshot::default();
    let mut owners = BTreeMap::<_, BTreeSet<_>>::new();
    let scans = map_worktrees(worktrees, |target| {
        changed_files_since(&target.path, target.base_commit.as_deref())
    });
    for (target, scan) in worktrees.iter().zip(scans) {
        let id = &target.id;
        let Ok(mut files) = scan else {
            continue;
        };
        files.retain(|file| {
            !target
                .excluded_paths
                .iter()
                .any(|p| file.starts_with(p.strip_prefix(".").unwrap_or(p)))
        });
        snapshot.changed_counts.insert(id.clone(), files.len());
        for file in files {
            owners.entry(file).or_default().insert(id);
        }
    }
    for (file, ids) in owners {
        if ids.len() >= 2 {
            snapshot
                .conflicts
                .insert(file, ids.into_iter().cloned().collect());
        }
    }
    snapshot
}

pub struct ConflictRadar {
    stop: Arc<AtomicBool>,
    targets: Arc<std::sync::Mutex<Arc<[ConflictTarget]>>>,
    generation: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl ConflictRadar {
    pub fn start(
        worktrees: Vec<ConflictTarget>,
        interval: Duration,
        tx: mpsc::Sender<AppEvent>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let targets = Arc::new(std::sync::Mutex::new(Arc::<[ConflictTarget]>::from(
            worktrees,
        )));
        let scan_targets = Arc::clone(&targets);
        let generation = Arc::new(AtomicU64::new(0));
        let scan_generation = Arc::clone(&generation);
        let handle = thread::Builder::new()
            .name("conflict-radar".into())
            .spawn(move || {
                let mut last = None;
                while !stopped.load(Ordering::Acquire) {
                    let observed = scan_generation.load(Ordering::Acquire);
                    let current = scan_targets
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let snapshot = scan_worktrees(&current);
                    if scan_generation.load(Ordering::Acquire) != observed {
                        last = None;
                        continue;
                    }
                    if last.as_ref() != Some(&snapshot) {
                        if tx
                            .send(AppEvent::ConflictSnapshot(snapshot.clone()))
                            .is_err()
                        {
                            break;
                        }
                        last = Some(snapshot);
                    }
                    let start = Instant::now();
                    while !stopped.load(Ordering::Acquire)
                        && start.elapsed() < interval
                        && scan_generation.load(Ordering::Acquire) == observed
                    {
                        thread::park_timeout(
                            interval
                                .saturating_sub(start.elapsed())
                                .min(Duration::from_millis(50)),
                        );
                    }
                }
            })
            .context("Starting conflict radar")?;
        Ok(Self {
            stop,
            targets,
            generation,
            handle: Some(handle),
        })
    }

    pub fn update_targets(&self, worktrees: Vec<ConflictTarget>) {
        let next = Arc::from(worktrees);
        *self.targets.lock().unwrap_or_else(|e| e.into_inner()) = next;
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Drop for ConflictRadar {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    fn target(id: &str, path: PathBuf) -> ConflictTarget {
        ConflictTarget {
            id: id.into(),
            path,
            ..ConflictTarget::default()
        }
    }

    #[test]
    fn skips_missing_worktrees_and_orders_unique_owners() -> Result<()> {
        let repo = TempRepo::new()?;
        std::fs::write(repo.0.join("shared"), "edit")?;
        let snapshot = scan_worktrees(&[
            target("missing", repo.0.join("gone")),
            target("b", repo.0.clone()),
            target("a", repo.0.clone()),
            target("a", repo.0.clone()),
        ]);
        assert_eq!(snapshot.changed_counts.len(), 2);
        assert_eq!(
            snapshot.conflicts[std::path::Path::new("shared")],
            ["a", "b"]
        );
        Ok(())
    }

    #[test]
    fn sends_initial_snapshot_only_once() -> Result<()> {
        let repo = TempRepo::new()?;
        let (tx, rx) = mpsc::channel();
        let mut radar = ConflictRadar::start(
            vec![target("a", repo.0.clone())],
            Duration::from_millis(20),
            tx,
        )?;
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(5))?, AppEvent::ConflictSnapshot(s) if s.changed_counts["a"] == 0)
        );
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(120)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        radar.stop();
        radar.stop();
        Ok(())
    }

    #[test]
    fn update_targets_rescans_with_the_new_worktree_set() -> Result<()> {
        let repo = TempRepo::new()?;
        std::fs::write(repo.0.join("shared"), "edit")?;
        let (tx, rx) = mpsc::channel();
        let radar = ConflictRadar::start(
            vec![target("old", repo.0.clone())],
            Duration::from_secs(30),
            tx,
        )?;
        let first = match rx.recv_timeout(Duration::from_secs(5))? {
            AppEvent::ConflictSnapshot(snapshot) => snapshot,
            _ => panic!("unexpected event"),
        };
        assert_eq!(first.changed_counts.get("old"), Some(&1));
        radar.update_targets(vec![target("new", repo.0.clone())]);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))? {
                AppEvent::ConflictSnapshot(snapshot)
                    if snapshot.changed_counts.get("new") == Some(&1) =>
                {
                    assert!(!snapshot.changed_counts.contains_key("old"));
                    break;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

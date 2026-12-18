use crate::config::CageConfig;
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fs,
    net::TcpListener,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, Default)]
pub struct HydrationReport {
    pub copied: Vec<PathBuf>,
    pub symlinked: Vec<PathBuf>,
    pub port: u16,
}

#[cfg(target_os = "linux")]
fn port_without_bind(tables: &Path, base: u16, end: u16, excluded: &BTreeSet<u16>) -> Result<u16> {
    // A sandbox can prohibit socket creation entirely. Keep the port hint
    // useful for offline tasks without assigning another local service's port.
    let mut used = BTreeSet::new();
    for table in ["tcp", "tcp6"] {
        let path = tables.join(table);
        let rows = match fs::read_to_string(&path) {
            Err(err) if table == "tcp6" && err.kind() == std::io::ErrorKind::NotFound => continue,
            result => {
                result.with_context(|| format!("Checking occupied ports in {}", path.display()))?
            }
        };
        for row in rows.lines().skip(1) {
            let local = row
                .split_whitespace()
                .nth(1)
                .context("Missing local TCP address")?;
            let (_, port) = local.rsplit_once(':').context("Missing local TCP port")?;
            used.insert(u16::from_str_radix(port, 16).context("Invalid local TCP port")?);
        }
    }
    (base..=end)
        .find(|port| !excluded.contains(port) && !used.contains(port))
        .context("No unused task port in range")
}

pub fn allocate_port_excluding(base_port: u16, excluded: &BTreeSet<u16>) -> Result<u16> {
    let end = base_port.saturating_add(500);
    let mut last_error = None;
    for candidate in base_port..=end {
        if excluded.contains(&candidate) {
            continue;
        }
        match TcpListener::bind(("127.0.0.1", candidate)) {
            Ok(listener) => {
                // Binding port zero asks the OS for an ephemeral port.
                let port = listener.local_addr().context("Reading bound port")?.port();
                if !excluded.contains(&port) {
                    return Ok(port);
                }
            }
            #[cfg(target_os = "linux")]
            Err(error) if error.raw_os_error() == Some(1) && candidate >= 1024 => {
                return port_without_bind(Path::new("/proc/net"), candidate, end, excluded);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::ErrorKind::AddrInUse.into()))
        .with_context(|| format!("Could not bind a loopback port in {base_port}..={end}"))
}

fn validate_path(relative: &Path) -> Result<()> {
    ensure!(
        relative.file_name().is_some()
            && relative.components().all(|part| match part {
                Component::Normal(name) => ![".git", ".cage"]
                    .iter()
                    .any(|reserved| name.eq_ignore_ascii_case(reserved)),
                Component::CurDir => true,
                _ => false,
            }),
        "Unsafe hydration path {}",
        relative.display()
    );
    Ok(())
}

fn prepare_parent(root: &Path, relative: &Path) -> Result<()> {
    let mut dir = root.to_path_buf();
    for component in relative
        .parent()
        .context("Missing hydration parent")?
        .components()
    {
        dir.push(component);
        ensure!(
            !dir.is_symlink(),
            "Refusing symlink parent {}",
            dir.display()
        );
    }
    fs::create_dir_all(&dir).with_context(|| format!("Creating {}", dir.display()))
}

fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    ensure!(
        !source.is_symlink() && !dest.is_symlink(),
        "Refusing to copy through symlink at {}",
        dest.display()
    );
    if source.is_file() {
        fs::copy(source, dest).with_context(|| format!("Copying {}", source.display()))?;
    } else {
        ensure!(source.is_dir(), "Unsupported file {}", source.display());
        fs::create_dir_all(dest).with_context(|| format!("Creating {}", dest.display()))?;
        for entry in fs::read_dir(source).context("Listing hydration source")? {
            let entry = entry.context("Reading hydration source entry")?;
            validate_path(Path::new(&entry.file_name()))?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn link(source: &Path, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(source, dest);
    #[cfg(windows)]
    let result = if source.is_dir() {
        std::os::windows::fs::symlink_dir(source, dest)
    } else {
        std::os::windows::fs::symlink_file(source, dest)
    };
    result.with_context(|| format!("Linking {}", dest.display()))
}

pub fn hydrate_worktree(
    repo_root: &Path,
    worktree_path: &Path,
    config: &CageConfig,
    excluded: &BTreeSet<u16>,
) -> Result<HydrationReport> {
    let port = allocate_port_excluding(config.base_port, excluded)?;
    hydrate_files(repo_root, worktree_path, config, port)
}

fn hydrate_files(
    repo_root: &Path,
    worktree_path: &Path,
    config: &CageConfig,
    port: u16,
) -> Result<HydrationReport> {
    let root = crate::git::canonicalize_path(repo_root).context("Resolving hydration root")?;
    let worktree = crate::git::canonicalize_path(worktree_path).context("Resolving worktree")?;
    let mut report = HydrationReport {
        port,
        ..Default::default()
    };
    for (paths, symlink) in [
        (&config.hydrate.copy, false),
        (&config.hydrate.symlink, true),
    ] {
        for relative in paths {
            validate_path(relative)?;
            let source = root.join(relative);
            if !source
                .try_exists()
                .with_context(|| format!("Checking {}", source.display()))?
            {
                continue;
            }
            let resolved =
                crate::git::canonicalize_path(&source).context("Resolving hydration source")?;
            let local = resolved
                .strip_prefix(&root)
                .context("Hydration source escapes repository")?;
            validate_path(local)?;
            ensure!(
                !worktree.starts_with(&resolved),
                "Hydration source contains worktree"
            );
            prepare_parent(&worktree, relative)?;
            let dest = worktree.join(relative);
            if symlink {
                if dest.is_symlink() || dest.try_exists().context("Checking link destination")? {
                    continue;
                }
                link(&source, &dest)?;
                report.symlinked.push(relative.clone());
            } else {
                copy_tree(&resolved, &dest)?;
                report.copied.push(relative.clone());
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn skips_busy_port() -> Result<()> {
        let _repo = TempRepo::new()?;
        let listener = match TcpListener::bind(("127.0.0.1", 0)) {
            Ok(listener) => listener,
            #[cfg(target_os = "linux")]
            Err(error) if error.raw_os_error() == Some(1) => {
                // Simulate occupied loopback and wildcard sockets in both tables.
                let tables = &_repo.0;
                fs::write(tables.join("tcp"), "sl local_address\n0: 0100007F:0FA0\n")?;
                fs::write(
                    tables.join("tcp6"),
                    "sl local_address\n0: 00000000000000000000000000000000:0FA1\n",
                )?;
                let excluded = BTreeSet::from([4002]);
                assert_eq!(port_without_bind(tables, 4000, 4005, &excluded)?, 4003);
                assert!(port_without_bind(tables, 4000, 4002, &excluded).is_err());
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        let port = listener.local_addr()?.port();
        assert!(allocate_port_excluding(port, &BTreeSet::new())? > port);
        Ok(())
    }

    #[test]
    fn recursive_copy_and_existing_link_destination() -> Result<()> {
        let repo = TempRepo::new()?;
        let tree = repo.0.join("tree");
        let nested = Path::new("assets").join("data");
        fs::create_dir_all(repo.0.join(&nested))?;
        fs::write(repo.0.join(&nested).join("file"), "test")?;
        fs::create_dir_all(tree.join("target"))?;
        fs::create_dir(repo.0.join("target"))?;
        fs::create_dir(repo.0.join("node_modules"))?;
        let mut config = CageConfig::default();
        config.hydrate.copy = vec![nested.clone()];
        config.hydrate.symlink = vec!["node_modules".into(), "target".into()];
        let report = hydrate_files(&repo.0, &tree, &config, 4000)?;

        assert_eq!(fs::read(tree.join(nested).join("file"))?, b"test");
        assert_eq!(report.symlinked, [Path::new("node_modules")]);
        assert!(tree.join("node_modules").is_symlink());
        assert!(!tree.join("target").is_symlink());
        config.hydrate.copy = vec![Path::new("..").join("outside")];
        assert!(hydrate_files(&repo.0, &tree, &config, 4000).is_err());
        Ok(())
    }
}

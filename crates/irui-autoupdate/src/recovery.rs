//! Interrupted-swap recovery planning (`D45`) and multi-version delta-chain
//! planning (`D48`).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use semver::Version;

use crate::manifest::DeltaPatch;

/// Action recommended to leave an install target in a clean, runnable state
/// after a power loss or crash during an update swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryPlan {
    /// Target executable/bundle exists and no backup/staging leftovers were found.
    Clean,
    /// Target is missing while a backup exists; move `backup` back to `target`.
    RestoreBackup {
        /// Missing install target path.
        target: PathBuf,
        /// Backup file or directory to restore.
        backup: PathBuf,
    },
    /// Target exists and stale backup/staging files remain; remove them.
    CleanupLeftovers {
        /// Leftover paths safe to remove.
        paths: Vec<PathBuf>,
    },
}

/// Inspect `target` alongside sibling `<name>.bak` and `<name>.staging` files
/// and return the safest [`RecoveryPlan`].
pub fn inspect_swap_target(target: &Path) -> RecoveryPlan {
    let Some(file_name) = target.file_name().and_then(|n| n.to_str()) else {
        return RecoveryPlan::Clean;
    };
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let backup = parent.join(format!("{file_name}.bak"));
    let staging = parent.join(format!("{file_name}.staging"));

    let target_exists = fs::symlink_metadata(target).is_ok();
    let backup_exists = fs::symlink_metadata(&backup).is_ok();
    let staging_exists = fs::symlink_metadata(&staging).is_ok();

    if !target_exists && backup_exists {
        return RecoveryPlan::RestoreBackup {
            target: target.to_path_buf(),
            backup,
        };
    }

    let mut leftovers = Vec::new();
    if target_exists && backup_exists {
        leftovers.push(backup);
    }
    if staging_exists {
        leftovers.push(staging);
    }
    if leftovers.is_empty() {
        RecoveryPlan::Clean
    } else {
        RecoveryPlan::CleanupLeftovers { paths: leftovers }
    }
}

/// Execute a [`RecoveryPlan`] produced by [`inspect_swap_target`].
pub fn execute_recovery(plan: &RecoveryPlan) -> io::Result<()> {
    match plan {
        RecoveryPlan::Clean => Ok(()),
        RecoveryPlan::RestoreBackup { target, backup } => {
            if fs::symlink_metadata(target).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "recovery target already exists",
                ));
            }
            fs::rename(backup, target)
        }
        RecoveryPlan::CleanupLeftovers { paths } => {
            for path in paths {
                let Ok(meta) = fs::symlink_metadata(path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    fs::remove_file(path)?;
                } else {
                    fs::remove_dir_all(path)?;
                }
            }
            Ok(())
        }
    }
}

/// Plan the lowest-total-byte sequence of [`DeltaPatch`] hops from `from` to
/// `target_version`. Returns `None` if no chain connects them or if the caller
/// did not supply a `target_version`.
///
/// Each hop edge carries `(patch_size, edge_index)`. Patches without a declared
/// `size` are ignored so the planner never guesses unbounded downloads.
pub fn plan_delta_chain<'a>(
    deltas: &'a [DeltaPatch],
    from: &Version,
    edges: &[(Version, Version, usize)],
    target_version: &Version,
    full_download_bytes: Option<u64>,
) -> Option<Vec<&'a DeltaPatch>> {
    if from == target_version {
        return Some(Vec::new());
    }
    let mut adj: BTreeMap<&Version, Vec<(&Version, u64, usize)>> = BTreeMap::new();
    for (src, dst, idx) in edges {
        let Some(patch) = deltas.get(*idx) else {
            continue;
        };
        if &patch.from_version != src {
            continue;
        }
        let Some(size) = patch.size else {
            continue;
        };
        adj.entry(src).or_default().push((dst, size, *idx));
    }

    let mut dist: BTreeMap<&Version, u64> = BTreeMap::new();
    let mut prev: BTreeMap<&Version, (&Version, usize)> = BTreeMap::new();
    let mut heap: BinaryHeap<Reverse<(u64, &Version)>> = BinaryHeap::new();

    dist.insert(from, 0);
    heap.push(Reverse((0, from)));

    while let Some(Reverse((cost, node))) = heap.pop() {
        if let Some(&best) = dist.get(node) {
            if cost > best {
                continue;
            }
        }
        if node == target_version {
            if full_download_bytes.is_some_and(|full| cost >= full) {
                return None;
            }
            let mut chain = Vec::new();
            let mut cur = node;
            while let Some(&(p, idx)) = prev.get(cur) {
                chain.push(&deltas[idx]);
                cur = p;
            }
            chain.reverse();
            return Some(chain);
        }
        let Some(neighbors) = adj.get(node) else {
            continue;
        };
        for &(next, weight, idx) in neighbors {
            let next_cost = cost.saturating_add(weight);
            if dist.get(next).is_none_or(|&d| next_cost < d) {
                dist.insert(next, next_cost);
                prev.insert(next, (node, idx));
                heap.push(Reverse((next_cost, next)));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_delta(from: &str, size: u64) -> DeltaPatch {
        DeltaPatch {
            from_version: Version::parse(from).unwrap(),
            from_sha256: "a".repeat(64),
            url: format!("https://example.invalid/{from}.patch"),
            signature: "sig".into(),
            target_sha256: "b".repeat(64),
            size: Some(size),
        }
    }

    #[test]
    fn swap_recovery_restores_missing_target_and_cleans_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("app.bin");
        let backup = dir.path().join("app.bin.bak");
        let staging = dir.path().join("app.bin.staging");

        fs::write(&backup, b"old-good").unwrap();
        let plan = inspect_swap_target(&target);
        assert!(matches!(plan, RecoveryPlan::RestoreBackup { .. }));
        execute_recovery(&plan).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old-good");
        assert!(!backup.exists());

        fs::write(&staging, b"partial").unwrap();
        let clean_plan = inspect_swap_target(&target);
        assert!(matches!(clean_plan, RecoveryPlan::CleanupLeftovers { .. }));
        execute_recovery(&clean_plan).unwrap();
        assert!(!staging.exists());
        assert_eq!(inspect_swap_target(&target), RecoveryPlan::Clean);
    }

    #[test]
    fn delta_chain_picks_cheapest_path_and_falls_back_to_full() {
        let v1 = Version::parse("1.0.0").unwrap();
        let v2 = Version::parse("1.1.0").unwrap();
        let v3 = Version::parse("1.2.0").unwrap();
        let deltas = vec![
            mk_delta("1.0.0", 300),
            mk_delta("1.1.0", 250),
            mk_delta("1.0.0", 900),
        ];
        let edges = vec![
            (v1.clone(), v2.clone(), 0),
            (v2, v3.clone(), 1),
            (v1.clone(), v3.clone(), 2),
        ];

        let chain = plan_delta_chain(&deltas, &v1, &edges, &v3, Some(1000)).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].size, Some(300));
        assert_eq!(chain[1].size, Some(250));

        // Full download is smaller than 550 bytes -> return None to trigger full fetch.
        assert!(plan_delta_chain(&deltas, &v1, &edges, &v3, Some(500)).is_none());
    }
}

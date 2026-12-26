//! Mounted e-reader detection restricted strictly to caller-supplied mount roots.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Supported e-reader device families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    /// Kobo e-reader detected via `.kobo/KoboReader.sqlite`.
    Kobo,
    /// Kindle e-reader detected via `documents/` and `system/` directories.
    Kindle,
    /// Generic USB mass-storage or directory sync target.
    Generic,
}

/// Metadata describing a detected e-reader mount point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedDevice {
    pub kind: DeviceKind,
    pub root: PathBuf,
    pub label: String,
    pub books_dir: PathBuf,
    pub manifest_path: PathBuf,
}

/// Default manifest filename stored at the root of a synced device.
pub const DEVICE_MANIFEST_FILENAME: &str = ".genesis-manifest.json";
/// Legacy manifest filename accepted as a read fallback during upgrades.
pub const LEGACY_DEVICE_MANIFEST_FILENAME: &str = ".calibre-rs-manifest.json";

/// Detect a single e-reader device directly at `root`.
///
/// Never follows symlinks for marker detection and never inspects host mount tables.
pub fn detect_device(root: &Path) -> Option<DetectedDevice> {
    let meta = fs::symlink_metadata(root).ok()?;
    if !meta.file_type().is_dir() {
        return None;
    }

    let label = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "device".to_string());

    let manifest_path = root.join(DEVICE_MANIFEST_FILENAME);

    // Kobo: `.kobo/KoboReader.sqlite`
    let kobo_db = root.join(".kobo").join("KoboReader.sqlite");
    if is_regular_file(&kobo_db) {
        let books_dir = root.join("Books");
        return Some(DetectedDevice {
            kind: DeviceKind::Kobo,
            root: root.to_path_buf(),
            label,
            books_dir,
            manifest_path,
        });
    }

    // Kindle: `documents/` and `system/`
    let kindle_docs = root.join("documents");
    let kindle_sys = root.join("system");
    if is_real_dir(&kindle_docs) && is_real_dir(&kindle_sys) {
        return Some(DetectedDevice {
            kind: DeviceKind::Kindle,
            root: root.to_path_buf(),
            label,
            books_dir: kindle_docs,
            manifest_path,
        });
    }

    // Generic USB / directory target markers.
    let generic_marker = is_regular_file(&root.join(".calibre-device.json"))
        || is_regular_file(&root.join("driveinfo.calibre"))
        || is_regular_file(&root.join("metadata.calibre"))
        || is_regular_file(&manifest_path)
        || is_real_dir(&root.join("books"));
    if generic_marker {
        let books_dir = if is_real_dir(&root.join("books")) {
            root.join("books")
        } else {
            root.to_path_buf()
        };
        return Some(DetectedDevice {
            kind: DeviceKind::Generic,
            root: root.to_path_buf(),
            label,
            books_dir,
            manifest_path,
        });
    }

    None
}

/// Scan the caller-supplied `mount_roots` for Kobo, Kindle, and generic e-reader targets.
///
/// Each entry in `mount_roots` is checked directly as a device root; if it is not itself
/// a device, its immediate non-symlink child directories are inspected. Ordering is
/// deterministic (sorted by device root path).
pub fn detect_devices_in<I, P>(mount_roots: I) -> Vec<DetectedDevice>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let mut found = Vec::new();
    for root_ref in mount_roots {
        let root = root_ref.as_ref();
        if let Some(dev) = detect_device(root) {
            found.push(dev);
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        children.sort();
        for child in children {
            if let Some(dev) = detect_device(&child) {
                found.push(dev);
            }
        }
    }
    found.sort_by(|a, b| a.root.cmp(&b.root));
    found.dedup_by(|a, b| a.root == b.root);
    found
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
}

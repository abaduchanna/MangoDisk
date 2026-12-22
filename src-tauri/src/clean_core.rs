//! Platform-independent deletion core for the Android cleaner.
//!
//! Kept free of Tauri/Android dependencies so it can be unit-tested on any host
//! (`rustc --edition 2021 --test src-tauri/src/clean_core.rs`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path};
use std::thread;
use std::time::Duration;

/// Categories are deleted in this order: plain files first, whole folders next,
/// empty folders last (deepest first) so parents become empty before they are tried.
pub const CLEAN_ORDER: &[&str] = &[
    "temp_logs",
    "caches",
    "junk_meta",
    "apk_installers",
    "ai_models",
    "large_files",
    "dev_artifacts",
    "empty_dirs",
];

const RETRIES: u32 = 3;

/// Result of one forced deletion.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Bytes that really left the disk (partial deletions are counted honestly).
    pub freed: u64,
    /// `None` when the target is gone afterwards (including "was already gone").
    pub error: Option<String>,
}

/// Total size of a file or directory tree; symlinks are never followed.
pub fn tree_size(p: &Path) -> u64 {
    let md = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if !md.is_dir() {
        return md.len();
    }
    let mut total = 0u64;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = match fs::read_dir(&d) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(ft) if ft.is_dir() => stack.push(e.path()),
                Ok(_) => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                Err(_) => {}
            }
        }
    }
    total
}

/// Lexical safety check: inside `root`, never `root` itself, no `..` tricks.
pub fn is_safe_target(p: &Path, root: &Path) -> bool {
    if p == root || !p.starts_with(root) {
        return false;
    }
    !p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

/// Delete `p`, retrying and clearing the read-only bit, then verify it is gone.
/// Reports the bytes actually freed even when only part of a folder could be removed.
pub fn force_delete(p: &Path) -> Outcome {
    let md = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return Outcome { freed: 0, error: None }, // already gone (e.g. parent removed first)
    };
    let before = tree_size(p);
    let is_dir = md.is_dir();
    let mut last = String::new();

    for attempt in 0..RETRIES {
        let r = if is_dir { fs::remove_dir_all(p) } else { fs::remove_file(p) };
        match r {
            Ok(()) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => {
                last = e.to_string();
                if let Ok(m) = fs::symlink_metadata(p) {
                    let mut perm = m.permissions();
                    perm.set_readonly(false);
                    let _ = fs::set_permissions(p, perm);
                }
                thread::sleep(Duration::from_millis(60 * (attempt as u64 + 1)));
            }
        }
    }

    if fs::symlink_metadata(p).is_err() {
        return Outcome { freed: before, error: None };
    }
    let remaining = tree_size(p);
    Outcome {
        freed: before.saturating_sub(remaining),
        error: Some(if last.is_empty() { "still exists after delete".to_string() } else { last }),
    }
}

/// Expand a UI selection (whole categories, minus unticked items, plus single
/// ticked items from unticked categories) into an ordered, de-duplicated path list.
/// This is what lets "Clean" delete everything a category counted, not only the
/// few hundred rows the UI could render.
pub fn resolve_targets(
    full: &HashMap<String, Vec<(String, u64)>>,
    cats: &[String],
    exclude: &HashSet<String>,
    extra: &[String],
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: &str, out: &mut Vec<String>| {
        if seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    };

    for cat in CLEAN_ORDER {
        if !cats.iter().any(|c| c == cat) {
            continue;
        }
        let mut items: Vec<&(String, u64)> = match full.get(*cat) {
            Some(v) => v.iter().filter(|(p, _)| !exclude.contains(p)).collect(),
            None => continue,
        };
        if *cat == "empty_dirs" {
            items.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        }
        for (p, _) in items {
            push(p, &mut out);
        }
    }
    for p in extra {
        push(p, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mangodisk_test_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn deletes_file_and_reports_size() {
        let d = tmp("file");
        let f = d.join("a.tmp");
        fs::write(&f, vec![0u8; 1234]).unwrap();
        let o = force_delete(&f);
        assert_eq!(o, Outcome { freed: 1234, error: None });
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn deletes_readonly_file() {
        let d = tmp("ro");
        let f = d.join("ro.log");
        fs::write(&f, b"xx").unwrap();
        let mut p = fs::metadata(&f).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&f, p).unwrap();
        let o = force_delete(&f);
        assert!(o.error.is_none(), "{:?}", o);
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn deletes_tree_and_counts_all_bytes() {
        let d = tmp("tree");
        let t = d.join("node_modules");
        fs::create_dir_all(t.join("a/b")).unwrap();
        fs::write(t.join("a/x"), vec![0u8; 100]).unwrap();
        fs::write(t.join("a/b/y"), vec![0u8; 50]).unwrap();
        let o = force_delete(&t);
        assert_eq!(o, Outcome { freed: 150, error: None });
        assert!(!t.exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_target_is_not_a_failure() {
        let d = tmp("missing");
        let o = force_delete(&d.join("nope"));
        assert_eq!(o, Outcome { freed: 0, error: None });
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn safety_rejects_root_outside_and_dotdot() {
        let root = Path::new("/storage/emulated/0");
        assert!(!is_safe_target(Path::new("/storage/emulated/0"), root));
        assert!(!is_safe_target(Path::new("/data/x"), root));
        assert!(!is_safe_target(Path::new("/storage/emulated/0/../x"), root));
        assert!(is_safe_target(Path::new("/storage/emulated/0/Download/a.apk"), root));
    }

    #[test]
    fn selection_covers_whole_category_not_just_visible_rows() {
        let mut full: HashMap<String, Vec<(String, u64)>> = HashMap::new();
        full.insert(
            "temp_logs".into(),
            (0..1000).map(|i| (format!("/s/t{i}.tmp"), 10)).collect(),
        );
        full.insert("large_files".into(), vec![("/s/big.bin".into(), 99)]);
        let mut ex = HashSet::new();
        ex.insert("/s/t5.tmp".to_string());
        let t = resolve_targets(&full, &["temp_logs".to_string()], &ex, &["/s/big.bin".to_string()]);
        assert_eq!(t.len(), 1000); // 1000 - 1 excluded + 1 extra
        assert!(!t.contains(&"/s/t5.tmp".to_string()));
        assert_eq!(t.last().unwrap(), "/s/big.bin");
    }

    #[test]
    fn empty_dirs_go_deepest_first_and_last() {
        let mut full: HashMap<String, Vec<(String, u64)>> = HashMap::new();
        full.insert("empty_dirs".into(), vec![("/s/a".into(), 0), ("/s/a/b/c".into(), 0)]);
        full.insert("caches".into(), vec![("/s/a/b/c/f".into(), 5)]);
        let cats = vec!["empty_dirs".to_string(), "caches".to_string()];
        let t = resolve_targets(&full, &cats, &HashSet::new(), &[]);
        assert_eq!(t, vec!["/s/a/b/c/f", "/s/a/b/c", "/s/a"]);
    }
}

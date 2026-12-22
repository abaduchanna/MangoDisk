// MangoDisk Android Edition - REAL working junk scanner & cleaner.
// Scans public shared storage (/storage/emulated/0) plus the app's own cache,
// classifies junk (temp/log files, cache contents, empty dirs, huge files),
// and deletes ONLY validated paths under the scan root. No root required:
// uses the MANAGE_EXTERNAL_STORAGE ("All files access") grant.
#![cfg(target_os = "android")]

use crate::clean_core::{force_delete, is_safe_target, resolve_targets};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use tauri::command;
use tauri::Manager;

const SCAN_ROOT: &str = "/storage/emulated/0";
const MAX_ENTRIES_PER_CAT: usize = 400;
const MAX_WALK_FILES: u64 = 250_000;
const LARGE_FILE_MIN: u64 = 50 * 1024 * 1024;

// Path segments that mark a file as cache content (safe to delete)
const CACHE_DIR_NAMES: &[&str] = &[".cache", ".thumbnails", ".recycle", "caches"];
// Top-level segments we never descend into (kernel-locked on API 30+ anyway)
const SKIP_SEGMENTS: &[&str] = &["Android", "proc", "sys", "dev"];

fn is_temp_ext(name: &str) -> bool {
    let lower = name.to_lowercase();
    [".tmp", ".temp", ".log", ".bak", ".old", ".crdownload", ".part", ".partial", ".download"]
        .iter()
        .any(|e| lower.ends_with(e))
        || lower == "thumbs.db"
        || lower == ".ds_store"
}

// v1.3 (desktop Deep Cleanup parity, Android-safe subset)
// Rebuildable developer folders: deleting them only costs a re-download/rebuild.
const DEV_DIR_NAMES: &[&str] = &[
    "node_modules", "__pycache__", ".pytest_cache", ".gradle", ".dart_tool", ".next", ".nuxt",
    ".parcel-cache", ".mypy_cache", ".tox",
];

fn ext_lower(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

fn is_installer(name: &str) -> bool {
    matches!(ext_lower(name).as_str(), "apk" | "apks" | "xapk" | "apkm")
}

fn is_ai_model(name: &str) -> bool {
    matches!(
        ext_lower(name).as_str(),
        "gguf" | "ggml" | "safetensors" | "ckpt" | "onnx" | "tflite" | "pte" | "mlmodel"
    )
}

fn is_junk_meta(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "thumbs.db" | ".ds_store" | "desktop.ini")
}

#[derive(Serialize, Clone)]
pub struct JunkEntry {
    path: String,
    size: u64,
}

#[derive(Serialize, Clone)]
pub struct ScanResult {
    done: bool,
    scanned_files: u64,
    total_reclaimable: u64,
    counts: HashMap<String, u64>,
    bytes: HashMap<String, u64>,
    categories: HashMap<String, Vec<JunkEntry>>,
    truncated: bool,
    stopped_early: bool,
}

struct ScanState {
    running: AtomicBool,
    scanned: AtomicU64,
    result: Mutex<Option<ScanResult>>,
    /// Every path the scan counted, per category. The UI list is capped for rendering,
    /// but "Clean" must delete everything the totals include, so the full set lives here.
    full: Mutex<HashMap<String, Vec<(String, u64)>>>,
}

static SCAN: LazyLock<ScanState> = LazyLock::new(|| ScanState {
    running: AtomicBool::new(false),
    scanned: AtomicU64::new(0),
    result: Mutex::new(None),
    full: Mutex::new(HashMap::new()),
});

const CATEGORIES: &[&str] = &[
    "temp_logs", "caches", "junk_meta", "empty_dirs", "apk_installers", "dev_artifacts",
    "ai_models", "large_files",
];

struct Walker {
    lists: HashMap<String, Vec<JunkEntry>>,
    full: HashMap<String, Vec<(String, u64)>>,
    counts: HashMap<String, u64>,
    bytes: HashMap<String, u64>,
    files_seen: u64,
    truncated: bool,
    stopped_early: bool,
}

impl Walker {
    fn new() -> Self {
        Walker {
            lists: CATEGORIES.iter().map(|c| (c.to_string(), Vec::new())).collect(),
            full: HashMap::new(),
            counts: HashMap::new(),
            bytes: HashMap::new(),
            files_seen: 0,
            truncated: false,
            stopped_early: false,
        }
    }

    fn push(&mut self, cat: &str, e: JunkEntry) {
        *self.counts.entry(cat.to_string()).or_insert(0) += 1;
        *self.bytes.entry(cat.to_string()).or_insert(0) += e.size;
        self.full.entry(cat.to_string()).or_default().push((e.path.clone(), e.size));
        let list = match self.lists.get_mut(cat) {
            Some(l) => l,
            None => return,
        };
        if list.len() < MAX_ENTRIES_PER_CAT {
            list.push(e);
        } else {
            // keep only the biggest for large files; others just count
            if cat == "large_files" {
                if let Some(max_i) =
                    list.iter().enumerate().min_by_key(|(_, x)| x.size).map(|(i, _)| i)
                {
                    if list[max_i].size < e.size {
                        list[max_i] = e;
                    }
                }
            } else if cat != "dev_artifacts" && cat != "ai_models" && cat != "apk_installers" {
                self.truncated = true;
            }
        }
    }

    fn has_cache_parent(rel: &Path) -> bool {
        rel.components().any(|c| {
            let s = c.as_os_str().to_string_lossy().to_lowercase();
            CACHE_DIR_NAMES.contains(&s.as_str())
        })
    }
}

fn dir_size(path: &Path, budget: u64) -> (u64, bool) {
    let mut total = 0u64;
    let mut n = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(d) = stack.pop() {
        if n > budget {
            return (total, true);
        }
        let rd = match fs::read_dir(&d) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for e in rd.flatten() {
            n += 1;
            let p = e.path();
            match e.file_type() {
                Ok(ft) if ft.is_dir() => stack.push(p),
                Ok(_) => {
                    if let Ok(md) = e.metadata() {
                        total += md.len();
                    }
                }
                Err(_) => {}
            }
        }
    }
    (total, false)
}

fn scan_worker() {
    let mut w = Walker::new();
    // BFS (not DFS): every top-level folder is visited before deep subtrees,
    // so hitting the walk budget never starves whole folders of coverage.
    let mut queue: VecDeque<(PathBuf, PathBuf)> = VecDeque::new();
    queue.push_back((PathBuf::from(SCAN_ROOT), PathBuf::new()));

    while let Some((abs, rel)) = queue.pop_front() {
        if w.files_seen > MAX_WALK_FILES {
            w.stopped_early = true;
            break;
        }
        let rd = match fs::read_dir(&abs) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let mut child_count = 0u64;
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let ft = match entry.file_type() {
                Ok(f) => f,
                Err(_) => continue,
            };
            let child_abs = abs.join(&name);
            let child_rel = rel.join(&name);

            if ft.is_dir() {
                child_count += 1;
                let lower = name.to_lowercase();
                if rel.as_os_str().is_empty() && SKIP_SEGMENTS.contains(&lower.as_str()) {
                    continue;
                }
                if DEV_DIR_NAMES.contains(&lower.as_str()) {
                    // one entry for the whole rebuildable folder; never descend
                    let (size, _) = dir_size(&child_abs, 40_000);
                    w.push(
                        "dev_artifacts",
                        JunkEntry { path: child_abs.to_string_lossy().to_string(), size },
                    );
                    continue;
                }
                queue.push_back((child_abs, child_rel));
            } else if ft.is_file() {
                child_count += 1;
                w.files_seen += 1;
                SCAN.scanned.store(w.files_seen, Ordering::Relaxed);
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                let je = JunkEntry { path: child_abs.to_string_lossy().to_string(), size };
                if is_installer(&name) {
                    w.push("apk_installers", je);
                    continue;
                }
                if is_ai_model(&name) && size >= 1024 * 1024 {
                    w.push("ai_models", je);
                    continue;
                }
                if size >= LARGE_FILE_MIN {
                    w.push("large_files", je);
                    continue;
                }
                if Walker::has_cache_parent(&child_rel) {
                    w.push("caches", je);
                } else if is_temp_ext(&name) {
                    w.push("temp_logs", je);
                } else if is_junk_meta(&name) {
                    w.push("junk_meta", je);
                }
            }
        }
        if child_count == 0 && !rel.as_os_str().is_empty() {
            w.push(
                "empty_dirs",
                JunkEntry { path: abs.to_string_lossy().to_string(), size: 0 },
            );
        }
    }

    // sort large files desc for display (biggest space hogs first)
    for key in ["large_files", "dev_artifacts", "ai_models", "apk_installers"] {
        if let Some(l) = w.lists.get_mut(key) {
            l.sort_by(|a, b| b.size.cmp(&a.size));
        }
    }

    let total = w.bytes.values().sum::<u64>();
    *SCAN.full.lock().unwrap() = std::mem::take(&mut w.full);
    let result = ScanResult {
        done: true,
        scanned_files: w.files_seen,
        total_reclaimable: total,
        counts: w.counts,
        bytes: w.bytes,
        categories: w.lists,
        truncated: w.truncated,
        stopped_early: w.stopped_early,
    };

    let mut st = SCAN.result.lock().unwrap();
    *st = Some(result);
    SCAN.running.store(false, Ordering::Relaxed);
}

#[derive(Serialize)]
pub struct Overview {
    total_bytes: u64,
    free_bytes: u64,
    used_bytes: u64,
    scan_root: String,
    permission_ok: bool,
    app_cache_bytes: u64,
    app_cache_path: String,
}

fn statvfs_totals(path: &str) -> Option<(u64, u64)> {
    use std::ffi::CString;
    let c = CString::new(path).ok()?;
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        let bs = st.f_frsize as u64;
        Some((st.f_blocks as u64 * bs, st.f_bavail as u64 * bs))
    }
}

fn app_cache_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_cache_dir().ok()
}

fn quick_cache_size(p: &Path) -> u64 {
    let (size, _) = dir_size(p, 60_000);
    size
}

#[command]
pub fn mobile_storage_overview(app: tauri::AppHandle) -> Overview {
    let (total, free) = statvfs_totals(SCAN_ROOT).unwrap_or((0, 0));
    let used = total.saturating_sub(free);
    let cache = app_cache_dir(&app);
    Overview {
        total_bytes: total,
        free_bytes: free,
        used_bytes: used,
        scan_root: SCAN_ROOT.to_string(),
        permission_ok: Path::new(SCAN_ROOT).is_dir() && fs::read_dir(SCAN_ROOT).is_ok(),
        app_cache_bytes: cache.as_deref().map(quick_cache_size).unwrap_or(0),
        app_cache_path: cache
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
    }
}

#[command]
pub fn mobile_scan_start() -> bool {
    if SCAN.running.swap(true, Ordering::SeqCst) {
        return false; // already running
    }
    SCAN.scanned.store(0, Ordering::Relaxed);
    {
        let mut st = SCAN.result.lock().unwrap();
        *st = None;
    }
    std::thread::spawn(scan_worker);
    true
}

#[derive(Serialize)]
pub struct ScanStatus {
    running: bool,
    scanned: u64,
    result: Option<ScanResult>,
}

#[command]
pub fn mobile_scan_status() -> ScanStatus {
    ScanStatus {
        running: SCAN.running.load(Ordering::Relaxed),
        scanned: SCAN.scanned.load(Ordering::Relaxed),
        result: SCAN.result.lock().unwrap().clone(),
    }
}

#[derive(Serialize, Default)]
pub struct CleanReport {
    /// Items that are really gone from disk.
    deleted: u64,
    /// Bytes the cleaner removed (counted per item, partial folder removals included).
    freed_bytes: u64,
    /// Bytes the scan promised for the items that could not be removed.
    blocked_bytes: u64,
    /// Real change in free space on the volume, measured before/after with statvfs.
    disk_freed_bytes: u64,
    /// Items that Android or the file system refused to delete.
    failed: Vec<String>,
    /// First few refusal reasons, so the UI can explain instead of guessing.
    failed_reasons: Vec<String>,
}

fn free_bytes() -> u64 {
    statvfs_totals(SCAN_ROOT).map(|(_, free)| free).unwrap_or(0)
}

/// Delete every path in order, verifying each one is gone, and measure the real disk change.
fn run_clean(targets: Vec<(String, u64)>) -> CleanReport {
    let root = PathBuf::from(SCAN_ROOT);
    let free_before = free_bytes();
    let mut report = CleanReport::default();

    for (raw, promised) in targets {
        let p = PathBuf::from(&raw);
        // The parent is resolved so a symlinked folder cannot lead outside the scan root;
        // the target itself is never followed.
        let parent_ok = p
            .parent()
            .and_then(|d| d.canonicalize().ok())
            .map(|d| d.starts_with(&root))
            .unwrap_or(false);
        if !parent_ok || !is_safe_target(&p, &root) {
            report.blocked_bytes += promised;
            report.failed.push(raw);
            continue;
        }
        let out = force_delete(&p);
        report.freed_bytes += out.freed;
        match out.error {
            None => report.deleted += 1,
            Some(reason) => {
                report.blocked_bytes += promised.saturating_sub(out.freed);
                if report.failed_reasons.len() < 5 {
                    report.failed_reasons.push(format!("{}: {}", raw.trim_start_matches(SCAN_ROOT), reason));
                }
                report.failed.push(raw);
            }
        }
    }
    report.disk_freed_bytes = free_bytes().saturating_sub(free_before);
    report
}

/// Clean by category selection: deletes everything the scan counted for the ticked
/// categories (minus unticked rows), not only the capped rows the UI could render.
#[command]
pub fn mobile_clean_selection(cats: Vec<String>, exclude: Vec<String>, extra: Vec<String>) -> CleanReport {
    let exclude: HashSet<String> = exclude.into_iter().collect();
    let sizes: HashMap<String, u64> = {
        let full = SCAN.full.lock().unwrap();
        full.values().flatten().map(|(p, s)| (p.clone(), *s)).collect()
    };
    let paths = {
        let full = SCAN.full.lock().unwrap();
        resolve_targets(&full, &cats, &exclude, &extra)
    };
    let targets = paths
        .into_iter()
        .map(|p| {
            let s = sizes.get(&p).copied().unwrap_or(0);
            (p, s)
        })
        .collect();
    run_clean(targets)
}

/// Clean an explicit list of paths (single large file, duplicates, app tools).
#[command]
pub fn mobile_clean_files(paths: Vec<String>) -> CleanReport {
    run_clean(paths.into_iter().map(|p| (p, 0)).collect())
}

#[derive(Serialize)]
pub struct CacheClean {
    freed_bytes: u64,
    ok: bool,
    path: String,
}

#[command]
pub fn mobile_clean_app_cache(app: tauri::AppHandle) -> CacheClean {
    let before = app_cache_dir(&app).map(|p| quick_cache_size(&p)).unwrap_or(0);
    let path = app_cache_dir(&app);
    let mut ok = false;
    if let Some(dir) = &path {
        if let Ok(rd) = fs::read_dir(dir) {
            ok = true;
            for e in rd.flatten() {
                let p = e.path();
                let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            }
        }
    }
    CacheClean {
        freed_bytes: if ok { before } else { 0 },
        ok,
        path: path.map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
    }
}

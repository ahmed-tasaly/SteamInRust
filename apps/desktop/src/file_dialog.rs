//! Non-blocking `rfd::FileDialog` helpers so opening native file/folder
//! pickers never freezes the eframe/GTK/Wayland UI thread.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

static IN_FLIGHT: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
static PATH_RESULTS: Mutex<Option<HashMap<&'static str, PathBuf>>> = Mutex::new(None);
static PATHS_RESULTS: Mutex<Option<HashMap<&'static str, Vec<PathBuf>>>> = Mutex::new(None);

fn mark_in_flight(key: &'static str) -> bool {
    let mut guard = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    let set = guard.get_or_insert_with(HashSet::new);
    set.insert(key)
}

fn finish_in_flight(key: &'static str) {
    let mut guard = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = guard.as_mut() {
        set.remove(key);
    }
}

/// Spawn a non-blocking single-file picker. Poll with [`take_path`].
pub fn pick_file(ctx: &egui::Context, key: &'static str, filter: Option<(&str, &[&str])>) {
    if !mark_in_flight(key) {
        return;
    }
    let ctx = ctx.clone();
    let filter_owned = filter.map(|(name, exts)| (name.to_string(), exts.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
    std::thread::spawn(move || {
        let mut dlg = rfd::FileDialog::new();
        if let Some((name, exts)) = &filter_owned {
            let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            dlg = dlg.add_filter(name, &refs);
        }
        if let Some(path) = dlg.pick_file() {
            PATH_RESULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, path);
        }
        finish_in_flight(key);
        ctx.request_repaint();
    });
}

/// Spawn a non-blocking multi-file picker. Poll with [`take_paths`].
pub fn pick_files(ctx: &egui::Context, key: &'static str, filter: Option<(&str, &[&str])>) {
    if !mark_in_flight(key) {
        return;
    }
    let ctx = ctx.clone();
    let filter_owned = filter.map(|(name, exts)| (name.to_string(), exts.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
    std::thread::spawn(move || {
        let mut dlg = rfd::FileDialog::new();
        if let Some((name, exts)) = &filter_owned {
            let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            dlg = dlg.add_filter(name, &refs);
        }
        if let Some(paths) = dlg.pick_files().filter(|p| !p.is_empty()) {
            PATHS_RESULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, paths);
        }
        finish_in_flight(key);
        ctx.request_repaint();
    });
}

/// Spawn a non-blocking folder picker. Poll with [`take_path`].
pub fn pick_folder(ctx: &egui::Context, key: &'static str) {
    if !mark_in_flight(key) {
        return;
    }
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            PATH_RESULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, path);
        }
        finish_in_flight(key);
        ctx.request_repaint();
    });
}

/// Spawn a non-blocking save-file picker. Poll with [`take_path`].
pub fn save_file(ctx: &egui::Context, key: &'static str, file_name: &str) {
    if !mark_in_flight(key) {
        return;
    }
    let ctx = ctx.clone();
    let file_name = file_name.to_string();
    std::thread::spawn(move || {
        if let Some(path) = rfd::FileDialog::new().set_file_name(&file_name).save_file() {
            PATH_RESULTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_with(HashMap::new)
                .insert(key, path);
        }
        finish_in_flight(key);
        ctx.request_repaint();
    });
}

/// Take a completed single-file or folder result for `key`, if ready.
pub fn take_path(key: &'static str) -> Option<PathBuf> {
    PATH_RESULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|m| m.remove(key))
}

/// Take a completed multi-file result for `key`, if ready.
pub fn take_paths(key: &'static str) -> Option<Vec<PathBuf>> {
    PATHS_RESULTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|m| m.remove(key))
}

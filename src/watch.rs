use std::collections::BTreeSet;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFree, SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotifyDeregister, SHChangeNotifyEntry,
    SHChangeNotifyRegister, SHGetPathFromIDListW, SHCNE_ATTRIBUTES, SHCNE_DELETE, SHCNE_RENAMEFOLDER, SHCNE_RENAMEITEM, SHCNE_RMDIR,
    SHCNE_UPDATEDIR, SHCNE_UPDATEIMAGE, SHCNE_UPDATEITEM, SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_ShellLevel,
};

use crate::winutil::{from_wide, hs, WM_APP_SHELL};

//Eventos del shell que interesan

pub enum Change {
    Renamed(String, String),
    Deleted(String),
    Updated(String),
    IconsChanged,
    DirChanged,
}

//Registro de notificaciones por carpeta

pub struct Watcher {
    hwnd: HWND,
    dirs: BTreeSet<String>,
    regs: Vec<(u32, *mut ITEMIDLIST)>,
}

impl Watcher {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, dirs: BTreeSet::new(), regs: Vec::new() }
    }

    pub fn watch<'a>(&mut self, paths: impl Iterator<Item = &'a str>) {
        let dirs: BTreeSet<String> = paths
            .filter_map(|p| Path::new(p).parent())
            .filter(|d| d.is_dir())
            .map(|d| d.to_string_lossy().to_lowercase())
            .collect();
        if dirs == self.dirs {
            return;
        }
        self.clear();
        let events = (SHCNE_RENAMEITEM | SHCNE_RENAMEFOLDER | SHCNE_DELETE | SHCNE_RMDIR | SHCNE_UPDATEDIR | SHCNE_UPDATEITEM | SHCNE_ATTRIBUTES | SHCNE_UPDATEIMAGE).0 as i32;
        for dir in &dirs {
            unsafe {
                let pidl = ILCreateFromPathW(&hs(dir));
                if pidl.is_null() {
                    continue;
                }
                let entry = SHChangeNotifyEntry { pidl, fRecursive: false.into() };
                let id = SHChangeNotifyRegister(self.hwnd, SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery, events, WM_APP_SHELL, 1, &entry);
                if id == 0 {
                    ILFree(Some(pidl));
                    crate::winutil::log(&format!("No se pudo vigilar la carpeta {dir}"));
                } else {
                    self.regs.push((id, pidl));
                }
            }
        }
        self.dirs = dirs;
    }

    fn clear(&mut self) {
        for (id, pidl) in self.regs.drain(..) {
            unsafe {
                let _ = SHChangeNotifyDeregister(id);
                ILFree(Some(pidl));
            }
        }
        self.dirs.clear();
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.clear();
    }
}

fn pidl_path(pidl: *const ITEMIDLIST) -> Option<String> {
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 260];
    unsafe { SHGetPathFromIDListW(pidl, &mut buf).as_bool().then(|| from_wide(&buf)).filter(|s| !s.is_empty()) }
}

pub fn decode(wp: WPARAM, lp: LPARAM) -> Option<Change> {
    unsafe {
        let mut pidls: *mut *mut ITEMIDLIST = std::ptr::null_mut();
        let mut event = 0i32;
        let lock = SHChangeNotification_Lock(HANDLE(wp.0 as *mut _), lp.0 as u32, Some(&mut pidls), Some(&mut event));
        if lock.is_invalid() || pidls.is_null() {
            return None;
        }
        let first = pidl_path(*pidls);
        let second = pidl_path(*pidls.add(1));
        let _ = SHChangeNotification_Unlock(lock);
        let ev = event as u32;
        let is = |id: windows::Win32::UI::Shell::SHCNE_ID| ev & id.0 != 0;
        if is(SHCNE_RENAMEITEM) || is(SHCNE_RENAMEFOLDER) {
            let (old, new) = (first?, second);
            return Some(match new {
                Some(n) if !n.to_lowercase().contains("\\$recycle.bin\\") => Change::Renamed(old, n),
                _ => Change::Deleted(old),
            });
        }
        if is(SHCNE_DELETE) || is(SHCNE_RMDIR) {
            return first.map(Change::Deleted);
        }
        if is(SHCNE_UPDATEIMAGE) {
            return Some(Change::IconsChanged);
        }
        if is(SHCNE_UPDATEITEM) || is(SHCNE_ATTRIBUTES) {
            return Some(first.map(Change::Updated).unwrap_or(Change::DirChanged));
        }
        Some(Change::DirChanged)
    }
}

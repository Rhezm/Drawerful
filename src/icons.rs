use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};

use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SHDefExtractIconW, SIIGBF_RESIZETOFIT};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::canvas::Image;
use crate::winutil::{hs, WM_APP_ICON_READY};

type Key = (String, u32);

struct Done {
    key: Key,
    image: Option<Image>,
}

//Carga de iconos del shell en un hilo aparte

pub struct IconLoader {
    tx: Sender<Key>,
    rx: Receiver<Done>,
    pending: HashSet<Key>,
    cache: HashMap<Key, Option<Rc<Image>>>,
    custom: HashMap<String, Option<Rc<Image>>>,
}

impl IconLoader {
    pub fn new(notify: HWND) -> Self {
        let (tx, worker_rx) = channel::<Key>();
        let (worker_tx, rx) = channel::<Done>();
        let target = notify.0 as isize;
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            while let Ok(key) = worker_rx.recv() {
                let image = extract(&key.0, key.1);
                if worker_tx.send(Done { key, image }).is_err() {
                    break;
                }
                unsafe {
                    let _ = PostMessageW(Some(HWND(target as *mut _)), WM_APP_ICON_READY, WPARAM(0), LPARAM(0));
                }
            }
            unsafe { CoUninitialize() };
        });
        Self { tx, rx, pending: HashSet::new(), cache: HashMap::new(), custom: HashMap::new() }
    }

    pub fn get(&mut self, path: &str, size: u32) -> Option<Rc<Image>> {
        let key = (path.to_string(), size);
        if let Some(v) = self.cache.get(&key) {
            return v.clone();
        }
        if self.pending.insert(key.clone()) && self.tx.send(key.clone()).is_err() {
            self.pending.remove(&key);
        }
        None
    }

    pub fn collect(&mut self) -> bool {
        let mut any = false;
        while let Ok(done) = self.rx.try_recv() {
            self.pending.remove(&done.key);
            self.cache.insert(done.key, done.image.map(Rc::new));
            any = true;
        }
        any
    }

    pub fn retain_paths(&mut self, keep: &HashSet<String>) {
        self.cache.retain(|k, _| keep.contains(&k.0));
    }

    pub fn clear(&mut self) {
        self.cache.clear();
    }

    pub fn invalidate(&mut self, path: &str) {
        self.cache.retain(|k, _| k.0 != path);
    }

    pub fn custom(&mut self, file: &str) -> Option<Rc<Image>> {
        if let Some(v) = self.custom.get(file) {
            return v.clone();
        }
        let path = crate::config::icons_dir().join(file);
        let img = image::open(&path).ok().map(|i| {
            let rgba = i.to_rgba8();
            Rc::new(Image::from_rgba(rgba.width(), rgba.height(), rgba.as_raw()))
        });
        if img.is_none() {
            crate::winutil::log(&format!("No se pudo cargar el icono personalizado {}", path.display()));
        }
        self.custom.insert(file.to_string(), img.clone());
        img
    }

    pub fn clear_custom(&mut self) {
        self.custom.clear();
    }
}

fn extract(path: &str, size: u32) -> Option<Image> {
    if path.to_lowercase().ends_with(".url") {
        if let Some(img) = url_icon(path, size) {
            return Some(img);
        }
    }
    shell_icon(path, size)
}

fn shell_icon(path: &str, size: u32) -> Option<Image> {
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&hs(path), None).ok()?;
        let hbm = factory.GetImage(SIZE { cx: size as i32, cy: size as i32 }, SIIGBF_RESIZETOFIT).ok()?;
        let img = bitmap_to_image(hbm);
        let _ = DeleteObject(hbm.into());
        img
    }
}

unsafe fn bitmap_to_image(hbm: HBITMAP) -> Option<Image> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbm.into(), std::mem::size_of::<BITMAP>() as i32, Some((&mut bm as *mut BITMAP).cast())) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth.max(0) as u32, bm.bmHeight.unsigned_abs());
    if w == 0 || h == 0 {
        return None;
    }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u32; (w * h) as usize];
    let dc = GetDC(None);
    let lines = GetDIBits(dc, hbm, 0, h, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    if lines == 0 {
        return None;
    }
    normalize_alpha(&mut px);
    Some(Image { w, h, px })
}

fn normalize_alpha(px: &mut [u32]) {
    if px.iter().all(|p| p >> 24 == 0) {
        px.iter_mut().for_each(|p| *p |= 0xFF00_0000);
        return;
    }
    let straight = px.iter().any(|&p| {
        let a = p >> 24;
        ((p >> 16) & 0xFF) > a || ((p >> 8) & 0xFF) > a || (p & 0xFF) > a
    });
    if straight {
        for p in px.iter_mut() {
            let a = *p >> 24;
            let m = |v: u32| (v * a + 127) / 255;
            *p = (a << 24) | (m((*p >> 16) & 0xFF) << 16) | (m((*p >> 8) & 0xFF) << 8) | m(*p & 0xFF);
        }
    }
}

//Accesos directos de internet (.url): icono propio o caché de Steam

fn url_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        k.trim().eq_ignore_ascii_case(key).then(|| v.trim().to_string()).filter(|v| !v.is_empty())
    })
}

fn url_icon(path: &str, size: u32) -> Option<Image> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if let Some(file) = url_field(&text, "IconFile").filter(|f| std::path::Path::new(f).is_file()) {
        let index = url_field(&text, "IconIndex").and_then(|i| i.parse().ok()).unwrap_or(0);
        if let Some(img) = file_icon(&file, index, size) {
            return Some(img);
        }
    }
    let url = url_field(&text, "URL")?;
    let appid = url.to_lowercase().strip_prefix("steam://rungameid/")?.split(|c: char| !c.is_ascii_digit()).next()?.to_string();
    steam_icon(&appid, size)
}

fn file_icon(file: &str, index: i32, size: u32) -> Option<Image> {
    if file.to_lowercase().ends_with(".ico") {
        if let Ok(img) = image::open(file) {
            return Some(scaled(img, size));
        }
    }
    unsafe {
        let mut hicon = HICON::default();
        SHDefExtractIconW(&hs(file), index, 0, Some(&mut hicon), None, size).ok().ok()?;
        if hicon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let img = if GetIconInfo(hicon, &mut info).is_ok() {
            let img = bitmap_to_image(info.hbmColor);
            let _ = DeleteObject(info.hbmColor.into());
            let _ = DeleteObject(info.hbmMask.into());
            img
        } else {
            None
        };
        let _ = DestroyIcon(hicon);
        img
    }
}

fn scaled(img: image::DynamicImage, size: u32) -> Image {
    let img = if img.width() > size * 2 || img.height() > size * 2 { img.resize(size, size, image::imageops::FilterType::Lanczos3) } else { img };
    let rgba = img.to_rgba8();
    Image::from_rgba(rgba.width(), rgba.height(), rgba.as_raw())
}

fn steam_icon(appid: &str, size: u32) -> Option<Image> {
    let root = crate::winutil::read_reg_str("Software\\Valve\\Steam", "SteamPath")?;
    let cache = std::path::Path::new(&root).join("appcache").join("librarycache");
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(cache.join(appid)) {
        for e in entries.flatten() {
            let p = e.path();
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if stem.len() == 40 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
                candidates.push(p);
            }
        }
    }
    candidates.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX));
    candidates.push(cache.join(format!("{appid}_icon.jpg")));
    candidates.iter().filter(|p| p.is_file()).find_map(|p| image::open(p).ok()).map(|img| scaled(img, size))
}

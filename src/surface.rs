use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::core::{s, w};
use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWCP_ROUNDSMALL,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::canvas::Canvas;

//Desenfoque en vivo de lo que hay detrás de la ventana (lo calcula Windows)

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32,
    animation: u32,
}

#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const DWM_COLOR_NONE: u32 = 0xFFFF_FFFE;

fn set_accent(hwnd: HWND, on: bool) -> bool {
    type SetAttr = unsafe extern "system" fn(HWND, *mut CompositionData) -> windows::core::BOOL;
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return false };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return false };
        let f: SetAttr = std::mem::transmute(f);
        let mut policy = AccentPolicy { state: if on { ACCENT_ENABLE_BLURBEHIND } else { 0 }, flags: 0, color: 0, animation: 0 };
        let mut data = CompositionData {
            attribute: WCA_ACCENT_POLICY,
            data: (&mut policy as *mut AccentPolicy).cast(),
            size: std::mem::size_of::<AccentPolicy>(),
        };
        f(hwnd, &mut data) == TRUE
    }
}

//Devuelve el radio de esquina (sin escalar) con el que debe dibujarse el panel:
//Windows recorta el desenfoque y solo admite 0, 4 u 8 px

pub fn live_blur(hwnd: HWND, on: bool, radius: f32) -> f32 {
    let on = set_accent(hwnd, on) && on;
    let (pref, r) = match radius {
        _ if !on => (DWMWCP_DONOTROUND, radius),
        r if r < 2.0 => (DWMWCP_DONOTROUND, 0.0),
        r if r < 6.0 => (DWMWCP_ROUNDSMALL, 4.0),
        _ => (DWMWCP_ROUND, 8.0),
    };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, (&DWM_COLOR_NONE as *const u32).cast(), 4);
        match DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&pref as *const _ as *const core::ffi::c_void).cast(), 4) {
            Ok(()) => r,
            Err(_) if on => 0.0,
            Err(_) => radius,
        }
    }
}

//Superficie DIB para ventanas con transparencia por píxel

pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Surface {
    fn create(w: i32, h: i32) -> Result<Self, String> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err("CreateCompatibleDC falló".into());
            }
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err(format!("No se pudo crear un bitmap de {w}x{h}"));
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Self { dc, bmp, old, bits: bits.cast(), w, h })
        }
    }

    pub fn present(slot: &mut Option<Surface>, hwnd: HWND, cv: &Canvas, x: i32, y: i32, alpha: u8) -> Result<(), String> {
        let needs_new = slot.as_ref().map(|s| s.w != cv.w || s.h != cv.h).unwrap_or(true);
        if needs_new {
            *slot = None;
            *slot = Some(Self::create(cv.w, cv.h)?);
        }
        let s = slot.as_ref().unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(cv.px.as_ptr(), s.bits, cv.px.len());
        }
        s.update(hwnd, x, y, alpha)
    }

    pub fn update(&self, hwnd: HWND, x: i32, y: i32, alpha: u8) -> Result<(), String> {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
        let pos = POINT { x, y };
        let size = SIZE { cx: self.w, cy: self.h };
        let src = POINT { x: 0, y: 0 };
        unsafe {
            UpdateLayeredWindow(hwnd, None, Some(&pos), Some(&size), Some(self.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA)
                .map_err(|e| format!("UpdateLayeredWindow: {e}"))
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

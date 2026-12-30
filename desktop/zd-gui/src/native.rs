//! Windows shell integration. The subclass only queues events, never re-enters GPUI.
use anyhow::{Result, ensure};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::*, Threading::*},
    UI::{Accessibility::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
};
use zd_platform::wide;

pub fn hwnd(window: &gpui::Window) -> HWND {
    let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(window).unwrap().as_raw() else {
        unreachable!()
    };
    h.hwnd.get() as HWND
}

pub struct Instance(OwnedHandle);
impl Instance {
    pub fn acquire(isolated: bool) -> Result<Option<Self>> {
        let suffix = if isolated { "-isolated" } else { "" };
        let name = wide(format!(
            r"Local\50LAB-ZDrive-{}{suffix}",
            zd_platform::sid_text()?
        ));
        let mut sd = zd_platform::descriptor(false)?;
        let sa = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_mut_ptr().cast(),
            bInheritHandle: 0,
        };
        // SAFETY: name and descriptor live through creation. An existing event belongs to this logon session.
        unsafe {
            let event = CreateEventW(&sa, 0, 0, name.as_ptr());
            ensure!(
                !event.is_null(),
                "Cannot acquire the desktop instance event."
            );
            let existing = GetLastError() == ERROR_ALREADY_EXISTS;
            let owner = OwnedHandle::from_raw_handle(event);
            if existing {
                SetEvent(event);
                Ok(None)
            } else {
                Ok(Some(Self(owner)))
            }
        }
    }
    pub fn requested(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }
}
pub fn alert(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("ZstdDrive").as_ptr(),
            MB_ICONWARNING,
        );
    }
}

const CALLBACK: u32 = WM_APP + 67;
pub const SHOW: u32 = 1;
pub const MENU: u32 = 2;
pub const RESTART: u32 = 4;
pub const END: u32 = 8;
pub const STYLE: u32 = 16;
static EVENTS: AtomicU32 = AtomicU32::new(0);
static CREATED: AtomicU32 = AtomicU32::new(0);
static LOCATION: AtomicU32 = AtomicU32::new(0);
unsafe extern "system" fn receive(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    if msg == CALLBACK {
        match l as u32 & 0xffff {
            NIN_SELECT | 1025 => {
                EVENTS.fetch_or(SHOW, Relaxed);
            }
            WM_CONTEXTMENU => {
                LOCATION.store(w as u32, Relaxed);
                EVENTS.fetch_or(MENU, Relaxed);
            }
            _ => {}
        }
        return 0;
    }
    if msg == CREATED.load(Relaxed) && msg != 0 {
        EVENTS.fetch_or(RESTART, Relaxed);
    }
    if msg == WM_QUERYENDSESSION {
        EVENTS.fetch_or(END, Relaxed);
    }
    if matches!(
        msg,
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE | WM_DPICHANGED
    ) {
        EVENTS.fetch_or(STYLE, Relaxed);
    }
    // SAFETY: forward untouched arguments down the subclass chain.
    unsafe { DefSubclassProc(h, msg, w, l) }
}
pub fn events() -> u32 {
    EVENTS.swap(0, Relaxed)
}
fn assign(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let len = dst.len() - 1;
    for (d, u) in dst[..len].iter_mut().zip(text.encode_utf16()) {
        *d = u
    }
}
// Composite an opaque badge over the small shell icon at the current tray DPI.
fn error_icon(base: HICON, side: i32) -> Option<HICON> {
    // SAFETY: the top-down DIB owns side * side BGRA pixels. Restore the previous
    // selection before deleting the DC. CreateIconIndirect copies both bitmaps.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bitmap);
        let drawn = DrawIconEx(dc, 0, 0, base, side, side, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        SelectObject(dc, old);
        DeleteDC(dc);
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (side * side) as usize);
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let x = (i as i32 % side) as f32 + 0.5;
            let y = (i as i32 / side) as f32 + 0.5;
            let radius = side as f32 * 0.30;
            let dx = (x - side as f32 + radius) / radius;
            let dy = (y - side as f32 + radius) / radius;
            let dist = dx * dx + dy * dy;
            if dist <= 1.0 {
                *pixel = if dx.abs() < 0.19
                    && ((-0.66..0.15).contains(&dy) || (0.32..0.68).contains(&dy))
                {
                    0xffffffff
                } else if dist > 0.84 {
                    0xff49121b
                } else {
                    0xffed304c
                };
            }
        }
        let mask_bits = vec![0u8; (side as usize).div_ceil(16) * 2 * side as usize];
        let mask = CreateBitmap(side, side, 1, 1, mask_bits.as_ptr().cast());
        let icon = if !mask.is_null() && drawn != 0 {
            CreateIconIndirect(&ICONINFO {
                fIcon: 1,
                hbmMask: mask,
                hbmColor: bitmap,
                ..Default::default()
            })
        } else {
            null_mut()
        };
        if !mask.is_null() {
            DeleteObject(mask);
        }
        DeleteObject(bitmap);
        (!icon.is_null()).then_some(icon)
    }
}

pub struct Tray {
    failing: bool,
    data: NOTIFYICONDATAW,
    pub online: bool,
    installed: bool,
    tip: String,
}
impl Tray {
    pub fn new(w: &gpui::Window) -> Self {
        let h = hwnd(w);
        // SAFETY: main window and class callback remain live throughout registration.
        unsafe {
            CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Relaxed,
            );
            let installed = SetWindowSubclass(h, Some(receive), 1, 0) != 0;
            let data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: h,
                uID: 1,
                uCallbackMessage: CALLBACK,
                ..Default::default()
            };
            let mut tray = Self {
                data,
                failing: false,
                online: false,
                installed,
                tip: String::new(),
            };
            tray.update("ZstdDrive · Status unavailable", true, false);
            tray
        }
    }
    pub fn update(&mut self, tip: &str, reset: bool, failing: bool) {
        if !self.installed || (!reset && self.online && self.tip == tip && failing == self.failing)
        {
            return;
        }
        self.failing = failing;
        self.tip = tip.into();
        assign(&mut self.data.szTip, tip);
        self.data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        // SAFETY: resource 101 is embedded in this executable. LR_SHARED keeps ownership in Windows.
        unsafe {
            let (anchor, _) = self.anchor();
            let sz = (16. * dpi(&anchor)).round() as i32;
            self.data.hIcon = LoadImageW(
                GetModuleHandleW(null_mut()),
                101usize as _,
                IMAGE_ICON,
                sz,
                sz,
                LR_SHARED,
            );
            if self.data.hIcon.is_null() {
                self.online = false;
                return;
            }
            let base = self.data.hIcon;
            if failing && let Some(icon) = error_icon(base, sz) {
                self.data.hIcon = icon;
            }
            self.online = Shell_NotifyIconW(NIM_MODIFY, &self.data) != 0
                || Shell_NotifyIconW(NIM_ADD, &self.data) != 0;
            if self.data.hIcon != base {
                DestroyIcon(self.data.hIcon);
                self.data.hIcon = base;
            }
            if self.online {
                self.data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                self.online = Shell_NotifyIconW(NIM_SETVERSION, &self.data) != 0;
            }
        }
    }
    pub fn explain(&mut self) {
        let mut d = self.data;
        d.uFlags = NIF_INFO;
        assign(&mut d.szInfoTitle, "ZstdDrive is still running");
        assign(
            &mut d.szInfo,
            "Click the tray icon to restore the window. Right-click it and choose Exit ZstdDrive to quit.",
        );
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }
    fn anchor(&self) -> (RECT, RECT) {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.data.hWnd,
            uID: 1,
            ..Default::default()
        };
        let mut r = RECT::default();
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if Shell_NotifyIconGetRect(&id, &mut r) < 0 {
                let loc = LOCATION.load(Relaxed);
                let mut pt = POINT {
                    x: loc as i16 as i32,
                    y: (loc >> 16) as i16 as i32,
                };
                if loc == 0 || loc == u32::MAX {
                    GetCursorPos(&mut pt);
                }
                r = RECT {
                    left: pt.x,
                    top: pt.y,
                    right: pt.x,
                    bottom: pt.y,
                }
            }
            GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi);
        }
        (r, mi.rcWork)
    }
    pub fn placement(&self, height: f32) -> RECT {
        let (icon, work) = self.anchor();
        placement(icon, work, dpi(&icon), height)
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data);
            RemoveWindowSubclass(self.data.hWnd, Some(receive), 1);
        }
    }
}
fn dpi(icon: &RECT) -> f32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        GetDpiForMonitor(
            MonitorFromRect(icon, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut x,
            &mut y,
        );
    }
    (x as f32 / 96.).max(1.)
}
pub fn placement(icon: RECT, work: RECT, scale: f32, height: f32) -> RECT {
    use crate::theme::token::*;
    let dip = |n: f32| (n * scale).round() as i32;
    let gap = dip(TRAY_ANCHORGAP);
    let width = dip(TRAY_WIDTH).min((work.right - work.left - 2 * gap).max(1));
    let height = dip(height.min(TRAY_MAXHEIGHT)).min((work.bottom - work.top - 2 * gap).max(1));
    let mut x = icon.right - width;
    let mut y = if icon.top - gap - height >= work.top + gap {
        icon.top - gap - height
    } else {
        icon.bottom + gap
    };
    if icon.right <= work.left || icon.left >= work.right {
        x = if icon.right <= work.left {
            icon.right + gap
        } else {
            icon.left - gap - width
        };
        y = icon.bottom - height;
    }
    x = x.max(work.left + gap).min(work.right - gap - width);
    y = y.max(work.top + gap).min(work.bottom - gap - height);
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}
pub fn popup(window: &gpui::Window, r: RECT) -> bool {
    let h = hwnd(window);
    unsafe {
        let style = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        SetWindowLongW(
            h,
            GWL_EXSTYLE,
            ((style | WS_EX_TOOLWINDOW) & !(WS_EX_APPWINDOW | WS_EX_NOACTIVATE)) as i32,
        );
        let ok = SetWindowPos(
            h,
            HWND_TOPMOST,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        ) != 0;
        // The popup still has a non-client resize frame on some Windows themes.
        // Size the client area to the menu, keeping the bottom anchor fixed.
        let mut client = RECT::default();
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if ok
            && GetClientRect(h, &mut client) != 0
            && GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
        {
            let height = r.bottom - r.top;
            let extra = (height - client.bottom).clamp(0, (r.top - mi.rcWork.top).max(0));
            if extra > 0 {
                SetWindowPos(
                    h,
                    HWND_TOPMOST,
                    r.left,
                    r.top - extra,
                    r.right - r.left,
                    height + extra,
                    SWP_NOACTIVATE,
                );
            }
        }
        SetForegroundWindow(h);
        ok
    }
}
pub fn toggle_maximize(w: &gpui::Window) {
    // GPUI's Windows zoom() always maximizes. Use the current native placement
    // so restore also works after a double-click or a Windows snap gesture.
    let h = hwnd(w);
    // SAFETY: h is the live GPUI window. Queue the change outside input dispatch.
    unsafe {
        ShowWindowAsync(
            h,
            if IsZoomed(h) != 0 {
                SW_RESTORE
            } else {
                SW_MAXIMIZE
            },
        );
    }
}
pub fn show(w: &gpui::Window, show: bool) {
    unsafe {
        let h = hwnd(w);
        ShowWindow(
            h,
            if !show {
                SW_HIDE
            } else if IsIconic(h) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        if show {
            SetForegroundWindow(h);
        }
    }
}
pub fn contrast() -> Option<[u32; 4]> {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        if SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, (&raw mut hc).cast(), 0) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            Some(
                [
                    COLOR_WINDOW,
                    COLOR_WINDOWTEXT,
                    COLOR_HIGHLIGHT,
                    COLOR_HIGHLIGHTTEXT,
                ]
                .map(|c| GetSysColor(c).swap_bytes() >> 8),
            )
        } else {
            None
        }
    }
}
pub fn animations() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) != 0
            && enabled != 0
    }
}
pub fn registry(path: &str, name: &str, default: u32) -> u32 {
    windows_registry::CURRENT_USER
        .open(path)
        .and_then(|k| k.get_u32(name))
        .unwrap_or(default)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn tray_badge_at_windows_scales() {
    // SAFETY: the shared stock icon remains owned by Windows. Each generated
    // icon is a private copy which the test releases after use.
    unsafe {
        let base = LoadIconW(null_mut(), IDI_APPLICATION);
        assert!(!base.is_null());
        for side in [16, 20, 24, 32, 48] {
            let icon = error_icon(base, side).expect("badge");
            assert_ne!(icon, base);
            assert_ne!(DestroyIcon(icon), 0);
        }
    }
}

//! Windows notification icon for the interactive dashboard. CLI and worker
//! invocations never create a window or participate in activation.
use crate::{
    chart::{count, decimal},
    engine::Stats,
};
use eframe::{CreationContext, egui};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, POINT},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Shell::*,
        WindowsAndMessaging::*,
    },
};

const CALLBACK: u32 = WM_APP + 0x351;
const ACTIVATE: u32 = WM_APP + 0x352;
const ID: usize = 0x5a44;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const OPEN: usize = 1;
const FOLDERS: usize = 2;
const ADD: usize = 3;
const SCAN: usize = 4;
const BENCH: usize = 5;
const SETTINGS: usize = 6;
const EXIT: usize = 7;

#[derive(Debug, Eq, PartialEq)]
pub enum Action {
    Tab(usize),
    Add,
    Scan,
    Flagged(bool),
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn assign(buf: &mut [u16], text: &str) {
    buf.fill(0);
    let mut n = 0;
    for c in text.chars() {
        if n + c.len_utf16() >= buf.len() {
            break;
        }
        n += c.encode_utf16(&mut buf[n..]).len();
    }
}

fn key(home: &Path) -> String {
    let hash = blake3::hash(home.as_os_str().as_encoded_bytes());
    format!("ZstdDrive.NTFS.{}", &hash.to_hex()[..24])
}

// Mark the root HWND independently of its title, so a previous release or
// an isolated test profile is never the target of a shell activation.
static INSTANCE: OnceLock<(OwnedHandle, Vec<u16>)> = OnceLock::new();
struct Lookup {
    property: *const u16,
    window: HWND,
}
unsafe extern "system" fn find_window(hwnd: HWND, data: isize) -> i32 {
    // SAFETY: EnumWindows is synchronous and owns no reference to Lookup.
    let lookup = unsafe { &mut *(data as *mut Lookup) };
    if unsafe { !GetPropW(hwnd, lookup.property).is_null() } {
        lookup.window = hwnd;
        return 0;
    }
    1
}

pub fn activate_existing(home: &Path, flag: bool, failed: bool) -> bool {
    let name = key(home);
    // SAFETY: Windows copies the name and returns a process-owned handle.
    let local_name = wide(&format!(r"Local\{name}"));
    let raw = unsafe { CreateMutexW(null(), 0, local_name.as_ptr()) };
    if raw.is_null() {
        return false;
    }
    let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let owner = unsafe { OwnedHandle::from_raw_handle(raw) };
    let property = wide(&name);
    if existing {
        // Allow an initial launch to finish its window creation.
        let start = Instant::now();
        let mut lookup = Lookup {
            property: property.as_ptr(),
            window: null_mut(),
        };
        while start.elapsed() < Duration::from_secs(4) {
            unsafe {
                EnumWindows(Some(find_window), std::ptr::addr_of_mut!(lookup) as isize);
            }
            if !lookup.window.is_null() {
                let mut pid = 0;
                unsafe {
                    GetWindowThreadProcessId(lookup.window, &mut pid);
                    if pid != 0 {
                        AllowSetForegroundWindow(pid);
                    }
                    // The second invocation already persisted --flag. No paths
                    // or caller pointers are accepted by the dashboard.
                    if PostMessageW(lookup.window, ACTIVATE, flag as usize, failed as isize) != 0 {
                        return true;
                    }
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    let _ = INSTANCE.set((owner, property));
    false
}

#[derive(Clone, PartialEq)]
struct Summary {
    status: String,
    throughput: String,
    cache: String,
    can_scan: bool,
    online: bool,
}
impl Summary {
    fn new(online: bool, s: &Stats, rates: [f64; 2]) -> Self {
        if !online {
            return Self {
                status: "Worker offline".into(),
                throughput: String::new(),
                cache: String::new(),
                can_scan: false,
                online,
            };
        }
        let plural = if s.active == 1 { "" } else { "s" };
        let mut status = format!("{} active folder{plural}", count(s.active));
        if !s.task.is_empty() {
            status.push_str(" · ");
            status.push_str(&s.task)
        }
        if s.errors != 0 {
            status.push_str(&format!(
                " · {} error{}",
                count(s.errors),
                if s.errors == 1 { "" } else { "s" }
            ));
        }
        let throughput = format!(
            "Compress {} · Read {} MiB/s",
            decimal(rates[0], 1),
            decimal(rates[1], 1)
        );
        let cache = if s.cache.limit_mib == 0 {
            "Driver cache off".to_owned()
        } else {
            format!(
                "Cache {} / {} MiB · {} hits",
                decimal(s.cache.blocks as f64 / 16., 1),
                count(s.cache.limit_mib),
                count(s.cache.hits)
            )
        };
        Self {
            status,
            throughput,
            cache,
            can_scan: s.active > 0 && s.task.is_empty(),
            online,
        }
    }
    fn tooltip(&self) -> String {
        let mut tip = format!("ZstdDrive · {}", self.status);
        if self.online {
            tip.push_str(&format!("\n{}\n{}", self.throughput, self.cache));
        }
        tip
    }
}

// The subclass can be reentered by a native menu, ShowWindow or shell call.
// Keep state on the owner thread, copy the Rc before invoking Win32, and
// queue actions for egui instead of borrowing the dashboard in a callback.
thread_local! {
    static WINDOW: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) };
}
struct Window {
    hwnd: HWND,
    ctx: egui::Context,
    taskbar_created: u32,
    active: Cell<bool>,
    exiting: Cell<bool>,
    explained: Cell<bool>,
    in_menu: Cell<bool>,
    summary: RefCell<Summary>,
    pending: RefCell<Vec<Action>>,
}
pub struct Tray(Rc<Window>);

impl Window {
    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ID as u32,
            ..Default::default()
        }
    }
    fn refresh(&self) {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CALLBACK;
        assign(&mut data.szTip, &self.summary.borrow().tooltip());
        // SAFETY: resource 101 is the original multi-size ZstdDrive tray icon.
        // LR_SHARED makes Windows responsible for its lifetime.
        unsafe {
            let side = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.hwnd));
            data.hIcon = LoadImageW(
                GetModuleHandleW(null()),
                101usize as _,
                IMAGE_ICON,
                side,
                side,
                LR_SHARED,
            );
            let mut ok = !data.hIcon.is_null()
                && (Shell_NotifyIconW(NIM_MODIFY, &data) != 0
                    || Shell_NotifyIconW(NIM_ADD, &data) != 0);
            if ok {
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                ok = Shell_NotifyIconW(NIM_SETVERSION, &data) != 0;
                if !ok {
                    Shell_NotifyIconW(NIM_DELETE, &data);
                }
            }
            self.active.set(ok);
            // Never strand a hidden dashboard if Explorer is unavailable.
            if !ok && IsWindowVisible(self.hwnd) == 0 && self.explained.get() {
                self.show();
            }
        }
    }
    fn hide(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            // Hidden winit windows do not receive ordinary redraws. Keep
            // the existing dashboard poll and rate sampler alive at 1 Hz.
            SetTimer(self.hwnd, ID, 1000, None);
        }
        if !self.explained.replace(true) {
            let mut data = self.data();
            data.uFlags = NIF_INFO;
            data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
            assign(
                &mut data.szInfoTitle,
                "ZstdDrive is in the notification area",
            );
            assign(
                &mut data.szInfo,
                "Click the icon to reopen the dashboard. Right-click for folder controls or Exit ZstdDrive.",
            );
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }
    fn show(&self) {
        unsafe {
            KillTimer(self.hwnd, ID);
            ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            SetForegroundWindow(self.hwnd);
        }
        self.ctx.request_repaint();
    }
    fn queue(&self, action: Action) {
        self.pending.borrow_mut().push(action);
        self.show();
    }
    fn menu(&self, point: usize) {
        if self.in_menu.replace(true) {
            return;
        }
        let info = self.summary.borrow().clone();
        let selected = unsafe { popup(self.hwnd, point, &info) };
        self.in_menu.set(false);
        match selected {
            OPEN => self.queue(Action::Tab(0)),
            FOLDERS => self.queue(Action::Tab(1)),
            BENCH => self.queue(Action::Tab(2)),
            SETTINGS => self.queue(Action::Tab(3)),
            ADD => self.queue(Action::Add),
            SCAN if info.can_scan => self.queue(Action::Scan),
            EXIT => {
                self.exiting.set(true);
                unsafe {
                    // eframe finishes a close on the next paint, even hidden.
                    PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
                    PostMessageW(self.hwnd, WM_PAINT, 0, 0);
                }
            }
            _ => unsafe {
                Shell_NotifyIconW(NIM_SETFOCUS, &self.data());
            },
        }
    }
}

unsafe fn popup(hwnd: HWND, location: usize, info: &Summary) -> usize {
    // TrackPopupMenu takes a physical screen position. A keyboard activation
    // can supply (-1,-1), in which case ask the shell for the actual anchor.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }
        let item = |id: usize, flags: u32, text: &str| {
            AppendMenuW(menu, flags, id, wide(text).as_ptr());
        };
        item(0, MF_GRAYED, &info.status.replace('&', "&&"));
        if info.online {
            item(0, MF_GRAYED, &info.throughput);
            item(0, MF_GRAYED, &info.cache);
        }
        item(0, MF_SEPARATOR, "");
        item(OPEN, MF_STRING, "&Open ZstdDrive");
        item(FOLDERS, MF_STRING, "&Folders");
        item(ADD, MF_STRING, "&Add folder…");
        item(
            SCAN,
            if info.can_scan { MF_STRING } else { MF_GRAYED },
            "&Scan now",
        );
        item(BENCH, MF_STRING, "&Benchmark");
        item(SETTINGS, MF_STRING, "Se&ttings");
        item(0, MF_SEPARATOR, "");
        item(
            EXIT,
            MF_STRING,
            if info.online {
                "E&xit ZstdDrive (keep worker running)"
            } else {
                "E&xit ZstdDrive"
            },
        );
        SetMenuDefaultItem(menu, OPEN as u32, 0);
        let mut p = POINT {
            x: location as i16 as i32,
            y: (location >> 16) as i16 as i32,
        };
        if (p.x == -1 && p.y == -1) || location == 0 {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: hwnd,
                uID: ID as u32,
                ..Default::default()
            };
            let mut r = Default::default();
            if Shell_NotifyIconGetRect(&id, &mut r) >= 0 {
                p.x = r.right;
                p.y = r.top;
            } else {
                GetCursorPos(&mut p);
            }
        }
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON
                | TPM_RETURNCMD
                | TPM_NONOTIFY
                | TPM_RIGHTALIGN
                | TPM_BOTTOMALIGN
                | TPM_WORKAREA,
            p.x,
            p.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        id as usize
    }
}

unsafe extern "system" fn receive(
    hwnd: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    _: usize,
) -> isize {
    let state = WINDOW.try_with(|s| s.borrow().clone()).ok().flatten();
    if let Some(t) = state
        && t.hwnd == hwnd
    {
        match msg {
            CALLBACK => {
                if (l as u32 >> 16) == ID as u32 {
                    match l as u32 & 0xffff {
                        NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => t.show(),
                        WM_CONTEXTMENU => t.menu(w),
                        _ => {}
                    }
                }
                return 0;
            }
            ACTIVATE => {
                if w == 1 {
                    t.queue(Action::Flagged(l != 0));
                } else {
                    t.show();
                }
                return 0;
            }
            WM_CLOSE if !t.exiting.get() && t.active.get() => {
                t.hide();
                return 0;
            }
            WM_TIMER if w == ID => {
                unsafe {
                    PostMessageW(hwnd, WM_PAINT, 0, 0);
                }
                return 0;
            }
            WM_NCDESTROY => {
                t.active.set(false);
                unsafe {
                    Shell_NotifyIconW(NIM_DELETE, &t.data());
                    RemoveWindowSubclass(hwnd, Some(receive), ID);
                }
            }
            m if m != 0 && m == t.taskbar_created => t.refresh(),
            WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => t.refresh(),
            _ => {}
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

impl Tray {
    pub fn new(cc: &CreationContext<'_>) -> Option<Self> {
        let RawWindowHandle::Win32(handle) = cc.window_handle().ok()?.as_raw() else {
            return None;
        };
        let hwnd = handle.hwnd.get() as HWND;
        let t = Rc::new(Window {
            hwnd,
            ctx: cc.egui_ctx.clone(),
            taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
            active: Cell::new(false),
            exiting: Cell::new(false),
            explained: Cell::new(false),
            in_menu: Cell::new(false),
            summary: RefCell::new(Summary::new(false, &Stats::default(), [0.; 2])),
            pending: RefCell::new(Vec::new()),
        });
        if unsafe { SetWindowSubclass(hwnd, Some(receive), ID, 0) } == 0 {
            return None;
        }
        WINDOW.with(|s| *s.borrow_mut() = Some(t.clone()));
        if let Some((_, property)) = INSTANCE.get() {
            unsafe {
                SetPropW(hwnd, property.as_ptr(), hwnd);
            }
        }
        t.refresh();
        Some(Self(t))
    }
    pub fn update(&mut self, online: bool, stats: &Stats, live: [f64; 2]) -> Vec<Action> {
        let next = Summary::new(online, stats, live);
        if *self.0.summary.borrow() != next || !self.0.active.get() {
            self.0.summary.replace(next);
            self.0.refresh();
        }
        self.0.pending.take()
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        WINDOW.with(|s| s.borrow_mut().take());
        unsafe {
            if RemoveWindowSubclass(self.0.hwnd, Some(receive), ID) != 0 {
                KillTimer(self.0.hwnd, ID);
                if let Some((_, property)) = INSTANCE.get() {
                    RemovePropW(self.0.hwnd, property.as_ptr());
                }
                Shell_NotifyIconW(NIM_DELETE, &self.0.data());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tooltip_and_scan_follow_worker() {
        let mut stats = Stats {
            active: 1,
            ..Default::default()
        };
        stats.cache.limit_mib = 512;
        stats.cache.blocks = 32;
        stats.cache.hits = 1_234_567;
        let rates = [1234.5, 7.3];
        let active = Summary::new(true, &stats, rates);
        assert!(active.can_scan);
        assert!(active.tooltip().contains("1 active folder"));
        assert!(active.tooltip().contains("1,234.5"));
        assert!(active.tooltip().contains("1,234,567 hits"));
        stats.task = "Restoring files".into();
        stats.errors = 1;
        let busy = Summary::new(true, &stats, rates);
        assert!(!busy.can_scan);
        assert!(busy.status.contains("Restoring files · 1 error"));
        let offline = Summary::new(false, &stats, rates);
        assert!(!offline.can_scan);
        assert_eq!(offline.tooltip(), "ZstdDrive · Worker offline");
    }

    #[test]
    fn tip_truncation_does_not_split_surrogates() {
        let mut out = [0u16; 5];
        assign(&mut out, "abc📁");
        assert_eq!(&out[3..], &[0, 0]);
        assign(&mut out, "ab📁");
        assert_eq!(String::from_utf16(&out[..4]).unwrap(), "ab📁");
        assert_eq!(out[4], 0);
    }
}

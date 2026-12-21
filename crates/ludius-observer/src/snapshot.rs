//! Snapshot: the windows on screen and their actionable elements, read through UIA (or the Java bridge).
use crate::lists::*;
use crate::{java, native, watchdog, win32_fast};
use ludius_proto::v1::{Element, Snapshot, Window, window::Kind};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG, E_POINTER, HWND, POINT};
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, HRESULT};

const CAP: usize = 200;
const MAX_VALUE: usize = 300;
const UIA_E_TIMEOUT: HRESULT = HRESULT(0x80131505_u32 as i32);
const UIA_E_ELEMENTNOTAVAILABLE: HRESULT = HRESULT(0x80040201_u32 as i32);

const PROPS: &[UIA_PROPERTY_ID] = &[
    UIA_ControlTypePropertyId, UIA_LocalizedControlTypePropertyId, UIA_NamePropertyId, UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId, UIA_FrameworkIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_HelpTextPropertyId,
    UIA_IsEnabledPropertyId, UIA_HasKeyboardFocusPropertyId, UIA_IsKeyboardFocusablePropertyId, UIA_IsPasswordPropertyId,
    UIA_LabeledByPropertyId, UIA_ValueValuePropertyId, UIA_ValueIsReadOnlyPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_RangeValueValuePropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ScrollVerticallyScrollablePropertyId, UIA_ScrollVerticalScrollPercentPropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId, UIA_IsRangeValuePatternAvailablePropertyId,
    UIA_LegacyIAccessibleNamePropertyId, UIA_LegacyIAccessibleStatePropertyId, UIA_LegacyIAccessibleDefaultActionPropertyId,
    UIA_LegacyIAccessibleValuePropertyId,
];

/// `--once --title`: observe this window as the foreground.
pub static FOREGROUND: AtomicIsize = AtomicIsize::new(0);

struct Raw {
    e: Element,
    kind: Kind,
    actionable: bool,
    context: String,
    busy: bool,
    content: Option<R>,
}

// Keep window eligibility intact. Within each window tier, preserve document
// order except for editors and the controls repeated after every chat post.
fn ranked_actions(raws: &[Raw], overlay: bool) -> Vec<usize> {
    let mut buckets: [Vec<usize>; 7] = Default::default();
    for (i, raw) in raws.iter().enumerate().filter(|(_, r)| r.actionable) {
        let e = &raw.e;
        if e.focused {
            buckets[0].push(i);
            continue;
        }
        let base = match (overlay, raw.kind) {
            (true, Kind::Popup | Kind::Owned) | (false, Kind::Foreground | Kind::Owned) => 1,
            (false, Kind::Shell) => 4,
            _ => continue,
        };
        let rank = if e.role == "edit" && !e.read_only {
            0
        } else if e.role == "button" && matches!(e.name.to_ascii_lowercase().as_str(),
            "add reaction" | "add a reaction" | "reply" | "reply in thread" | "more actions") {
            2
        } else {
            1
        };
        buckets[base + rank].push(i);
    }
    buckets.into_iter().flatten().collect()
}

type El = IUIAutomationElement;

// --- cached property reads ----------------------------------------------------------------------

fn var(c: &El, id: UIA_PROPERTY_ID) -> Option<VARIANT> {
    unsafe { c.GetCachedPropertyValue(id) }.ok()
}

fn vt(v: &VARIANT) -> VARENUM {
    unsafe { v.Anonymous.Anonymous.vt }
}

fn s(c: &El, id: UIA_PROPERTY_ID) -> String {
    match var(c, id) {
        Some(v) if vt(&v) == VT_BSTR => unsafe { v.Anonymous.Anonymous.Anonymous.bstrVal.to_string() },
        _ => String::new(),
    }
}

fn b(c: &El, id: UIA_PROPERTY_ID) -> bool {
    matches!(var(c, id), Some(v) if vt(&v) == VT_BOOL && unsafe { v.Anonymous.Anonymous.Anonymous.boolVal }.as_bool())
}

fn i(c: &El, id: UIA_PROPERTY_ID) -> i32 {
    match var(c, id) {
        Some(v) if vt(&v) == VT_I4 || vt(&v) == VT_INT => unsafe { v.Anonymous.Anonymous.Anonymous.lVal },
        Some(v) if vt(&v) == VT_UI4 || vt(&v) == VT_UINT => unsafe { v.Anonymous.Anonymous.Anonymous.ulVal as i32 },
        _ => 0,
    }
}

fn f(c: &El, id: UIA_PROPERTY_ID) -> Option<f64> {
    match var(c, id) {
        Some(v) if vt(&v) == VT_R8 => Some(unsafe { v.Anonymous.Anonymous.Anonymous.dblVal }),
        _ => None,
    }
}

fn bounds(c: &El) -> R {
    match unsafe { c.CachedBoundingRectangle() } {
        Ok(r) => R::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
        Err(_) => R::default(),
    }
}

fn role(c: &El) -> String {
    role_name(i(c, UIA_ControlTypePropertyId)).map_or_else(|| s(c, UIA_LocalizedControlTypePropertyId), str::to_string)
}

/// Cached children; a missing child array is no children.
fn kids(c: &El) -> windows::core::Result<Vec<El>> {
    match unsafe { c.GetCachedChildren() } {
        Ok(a) => {
            let n = unsafe { a.Length() }?;
            (0..n).map(|k| unsafe { a.GetElement(k) }).collect()
        }
        Err(e) if e.code() == E_POINTER || e.code().is_ok() => Ok(vec![]),
        Err(e) => Err(e),
    }
}

// --- windows --------------------------------------------------------------------------------------

fn overlaps(h: HWND, a: R) -> bool {
    let b = native::rect(h);
    b.x < a.x + a.w && a.x < b.x + b.w && b.y < a.y + a.h && a.y < b.y + b.h
}

fn style(h: HWND, index: WINDOW_LONG_PTR_INDEX) -> i64 {
    unsafe { GetWindowLongPtrW(h, index) as i64 }
}

const SHELL: &[&str] = &["Shell_TrayWnd", "NotifyIconOverflowWindow", "Windows.UI.Core.CoreWindow", "TopLevelWindowForOverflowXamlIsland", "Progman", "WorkerW"];
const NOT_APPS: &[&str] = &["Shell_TrayWnd", "Progman", "WorkerW", "Windows.UI.Core.CoreWindow", "Shell_SecondaryTrayWnd", "NotifyIconOverflowWindow"];

struct WinEntry {
    hwnd: HWND,
    kind: Kind,
    class_name: Option<String>,
    title: Option<String>,
    pid: Option<u32>,
    rect: Option<R>,
    owner: Option<HWND>,
}

/// Single-pass top-level window enumeration producing both `apps` (taskbar view) and the
/// observed windows (foreground, its owned windows, its popups, and the shell).
fn enumerate_windows() -> (Vec<WinEntry>, Vec<WinEntry>) {
    let forced = FOREGROUND.load(Ordering::Relaxed);
    let fg = if forced != 0 { HWND(forced as *mut _) } else { unsafe { GetForegroundWindow() } };
    let fg_pid = native::pid(fg);
    let fg_rect = native::rect(fg);
    let fg_class = native::class_name(fg);
    let (mut apps, mut owned, mut popups, mut shell) = (vec![], vec![], vec![], vec![]);
    let mut below = false;
    native::enum_windows(|h| {
        let is_fg = h == fg;
        if is_fg {
            below = true;
        }
        if !unsafe { IsWindowVisible(h) }.as_bool() || native::cloaked(h) {
            return true;
        }
        let cls = native::class_name(h);
        let own = native::owner(h);
        if own.is_invalid()
            && style(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as i64 == 0
            && !NOT_APPS.contains(&cls.as_str())
        {
            let title = native::title(h);
            if !title.is_empty() {
                apps.push(WinEntry { hwnd: h, kind: Kind::Unspecified, class_name: Some(cls.clone()), title: Some(title), pid: None, rect: None, owner: Some(own) });
            }
        }
        if is_fg || cls == "MSO_BORDEREFFECT_WINDOW_CLASS" {
            return true;
        }
        let mut o = own;
        while !o.is_invalid() {
            if o == fg {
                owned.push(WinEntry { hwnd: h, kind: Kind::Owned, class_name: Some(cls), title: None, pid: None, rect: None, owner: Some(own) });
                return true;
            }
            o = native::owner(o);
        }
        if SHELL.contains(&cls.as_str()) {
            let desktop = cls == "Progman" || cls == "WorkerW";
            if !desktop || ["Shell_TrayWnd", "Progman", "WorkerW"].contains(&fg_class.as_str()) || fg.is_invalid() {
                shell.push(WinEntry { hwnd: h, kind: Kind::Shell, class_name: Some(cls), title: None, pid: None, rect: None, owner: Some(own) });
            }
        } else {
            let pid = native::pid(h);
            let popup = style(h, GWL_STYLE) & WS_POPUP.0 as i64 != 0;
            if cls == "#32768" || (!below && pid == fg_pid && !fg.is_invalid() && popup && overlaps(h, fg_rect)) {
                popups.push(WinEntry { hwnd: h, kind: Kind::Popup, class_name: Some(cls), title: None, pid: Some(pid), rect: None, owner: Some(own) });
            }
        }
        true
    });
    let mut all = vec![];
    if !fg.is_invalid() {
        all.push(WinEntry { hwnd: fg, kind: Kind::Foreground, class_name: Some(fg_class), title: None, pid: Some(fg_pid), rect: Some(fg_rect), owner: None });
    }
    all.extend(owned);
    all.extend(popups);
    // A forced test foreground isolates the fixture from the host taskbar clock and notifications.
    if !cfg!(test) || forced == 0 {
        all.extend(shell);
    }
    (apps, all)
}

pub struct Snapshotter {
    uia: IUIAutomation2,
    root_cache: IUIAutomationCacheRequest,
    child_cache: IUIAutomationCacheRequest,
    subtree_cache: IUIAutomationCacheRequest,
    titlebar_cond: IUIAutomationCondition,
    wait_cursor: *mut std::ffi::c_void,
    appstarting_cursor: *mut std::ffi::c_void,
    ui_access: bool,
    ids: HashMap<String, u32>,
    next_id: u32,
    seq: u64,
}

struct Ctx<'a> {
    w: &'a Window,
    index: u32,
    found: Vec<Raw>,
    keys: HashSet<String>,
    sparse_document: bool,
    /// some of the tree could not be read: the window is reported incomplete, never as all there is
    incomplete: bool,
    budget_hit: bool,
    skipped_gone: u32,
    started: Instant,
    nodes: usize,
}

fn transient_gone(e: &windows::core::Error) -> bool {
    e.code() == UIA_E_ELEMENTNOTAVAILABLE || e.code() == E_INVALIDARG
}

impl Snapshotter {
    pub fn new(uia: IUIAutomation2, ui_access: bool) -> windows::core::Result<Snapshotter> {
        let make_cache = |scope: TreeScope| -> windows::core::Result<IUIAutomationCacheRequest> {
            let cache = unsafe { uia.CreateCacheRequest() }?;
            unsafe {
                for p in PROPS {
                    cache.AddProperty(*p)?;
                }
                cache.SetTreeScope(scope)?;
                let onscreen = uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
                cache.SetTreeFilter(&uia.CreateAndCondition(&uia.ControlViewCondition()?, &onscreen)?)?;
            }
            Ok(cache)
        };
        // Cache one level at a time. Outlook's left navigation provider can return a malformed
        // whole-subtree response; shallow requests also let us bound the walk between calls.
        // `root_cache` caches the window root and its immediate children; `child_cache` caches
        // only immediate children when descending so each node's properties are fetched once.
        let root_cache = make_cache(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
        let child_cache = make_cache(TreeScope_Children)?;
        // Classic Win32 fast path reads non-client TitleBar through UIA in a single cached call
        // so localized caption button names and SystemMenuBar match UIA exactly.
        let subtree_cache = make_cache(TreeScope_Subtree)?;
        let titlebar_cond = unsafe { uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_TitleBarControlTypeId.0)) }?;
        unsafe {
            subtree_cache.SetAutomationElementMode(AutomationElementMode_None)?;
        }
        let load_cursor = |id| unsafe { LoadCursorW(None, id) }.map(|c| c.0).unwrap_or(std::ptr::null_mut());
        Ok(Snapshotter {
            uia,
            root_cache,
            child_cache,
            subtree_cache,
            titlebar_cond,
            wait_cursor: load_cursor(IDC_WAIT),
            appstarting_cursor: load_cursor(IDC_APPSTARTING),
            ui_access,
            ids: HashMap::new(),
            next_id: 1,
            seq: 0,
        })
    }

    pub fn take(&mut self) -> Snapshot {
        let locked = native::session_locked();
        self.seq += 1;
        let mut snap = Snapshot {
            seq: self.seq,
            guest_time_ms: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64),
            screen_width: unsafe { GetSystemMetrics(SM_CXSCREEN) },
            screen_height: unsafe { GetSystemMetrics(SM_CYSCREEN) },
            dpi: unsafe { GetDpiForSystem() } as i32,
            user: std::env::var("USERNAME").unwrap_or_default(),
            locked,
            secure_desktop: !locked && !native::input_desktop_is_default(),
            ..Default::default()
        };
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if unsafe { GetCursorInfo(&mut ci) }.is_ok() {
            let POINT { x, y } = ci.ptScreenPos;
            (snap.cursor_x, snap.cursor_y) = (x, y);
            snap.busy_cursor = ci.hCursor.0 == self.wait_cursor || ci.hCursor.0 == self.appstarting_cursor;
        }
        if locked {
            return snap;
        }

        let (apps, windows) = enumerate_windows();
        let mut pid_cache: HashMap<u32, (String, bool)> = HashMap::new();
        for entry in apps {
            snap.apps.push(self.describe_window(&entry, &mut pid_cache));
        }
        let mut raws: Vec<Raw> = vec![];
        let mut keys = HashSet::new();
        for entry in windows {
            let hwnd = entry.hwnd;
            let kind = entry.kind;
            let mut w = self.describe_window(&entry, &mut pid_cache);
            let index = snap.windows.len() as u32;
            if !w.unresponsive && !w.elevated_unreadable {
                watchdog::step(&format!("read {} ({}) {kind:?}", w.class_name, w.process_name));
                let found = self.read_window(hwnd, &mut w, index, &mut keys);
                if found.iter().all(|r| r.e.role == "title bar" || r.e.ancestor_path.starts_with("title bar")) {
                    w.no_tree = true;
                }
                raws.extend(found);
            }
            snap.windows.push(w);
        }
        snap.indeterminate_progress = raws.iter().any(|r| r.busy);
        snap.context = raws.iter().filter(|r| !r.context.is_empty()).take(60).map(|r| r.context.clone()).collect();

        let overlay = snap.windows.iter().any(|w| w.modal || w.kind() == Kind::Popup);
        let ordered = ranked_actions(&raws, overlay);
        let actionable = raws.iter().filter(|r| r.actionable).count();
        snap.dropped_elements = actionable.saturating_sub(ordered.len().min(CAP)) as u32;
        let mut raws: Vec<Option<Raw>> = raws.into_iter().map(Some).collect();
        snap.elements = ordered.into_iter().take(CAP).filter_map(|k| raws[k].take()).map(|r| r.e).collect();
        snap
    }

    fn describe_window(&self, entry: &WinEntry, pid_cache: &mut HashMap<u32, (String, bool)>) -> Window {
        let h = entry.hwnd;
        let kind = entry.kind;
        let pid = entry.pid.unwrap_or_else(|| native::pid(h));
        let need_elevated = !self.ui_access;
        let (process_name, elevated) = pid_cache
            .entry(pid)
            .or_insert_with(|| native::process_info(pid, need_elevated));
        let mut w = Window {
            handle: h.0 as i64,
            title: entry.title.clone().unwrap_or_else(|| native::title(h)),
            class_name: entry.class_name.clone().unwrap_or_else(|| native::class_name(h)),
            process_name: process_name.clone(),
            pid,
            bounds: Some(entry.rect.unwrap_or_else(|| native::rect(h)).proto()),
            unresponsive: unsafe { IsHungAppWindow(h) }.as_bool(),
            elevated_unreadable: *elevated,
            ..Default::default()
        };
        w.set_kind(kind);
        if kind == Kind::Owned {
            let o = entry.owner.unwrap_or_else(|| native::owner(h));
            w.modal = !o.is_invalid() && !unsafe { IsWindowEnabled(o) }.as_bool();
        }
        w
    }

    fn read_window(&mut self, h: HWND, w: &mut Window, index: u32, keys: &mut HashSet<String>) -> Vec<Raw> {
        if java::is_java(h) {
            return self.read_java(h, w, index, keys);
        }
        if win32_fast::is_eligible_window(h, &w.class_name)
            && let Some(found) = self.try_read_win32(h, w, index, keys)
        {
            return found;
        }
        self.read_window_uia(h, w, index, keys)
    }

    fn read_window_uia(&mut self, h: HWND, w: &mut Window, index: u32, keys: &mut HashSet<String>) -> Vec<Raw> {
        let mut attempt = 0;
        loop {
            // A retry starts from the same keys, so its elements keep the keys the first pass would have given.
            let mut cx = Ctx { w, index, found: vec![], keys: keys.clone(), sparse_document: false, incomplete: false, budget_hit: false, skipped_gone: 0, started: Instant::now(), nodes: 0 };
            let mut stage = "ElementFromHandle";
            let r = unsafe { self.uia.ElementFromHandle(h) }.and_then(|e| {
                stage = "BuildUpdatedCache";
                unsafe { e.BuildUpdatedCache(&self.root_cache) }
            }).and_then(|root| {
                stage = "walk";
                let framework = s(&root, UIA_FrameworkIdPropertyId);
                let clip = R { x: cx.w.bounds.unwrap_or_default().x, ..rect_of(cx.w) };
                let children = match kids(&root) {
                    Ok(v) => v,
                    Err(err) if transient_gone(&err) => {
                        cx.incomplete = true;
                        cx.skipped_gone += 1;
                        return Ok(framework);
                    }
                    Err(err) => return Err(err),
                };
                self.walk_children(&children, 0, "", clip, false, None, None, &mut cx).map(|()| framework)
            });
            let (found, sparse, new_keys, incomplete, budget_hit, skipped_gone) =
                (cx.found, cx.sparse_document, cx.keys, cx.incomplete, cx.budget_hit, cx.skipped_gone);
            w.incomplete = incomplete;
            w.read_error.clear();
            if let Err(e) = &r {
                w.read_error = format!("{stage}: {e}");
            } else if budget_hit {
                w.read_error = "UIA tree read budget reached".into();
            } else if skipped_gone > 0 {
                w.read_error = format!("skipped {skipped_gone} unavailable UIA element(s)");
            } else if incomplete {
                w.read_error = "UIA tree depth limit reached".into();
            }
            match r {
                Ok(framework) => {
                    w.framework_id = framework;
                    if sparse && attempt == 0 {
                        attempt += 1;
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        continue;
                    }
                }
                Err(e) if e.code() == UIA_E_TIMEOUT => w.unresponsive = true,
                Err(e) if e.code() == UIA_E_ELEMENTNOTAVAILABLE || e.code() == E_INVALIDARG => w.incomplete = true,
                Err(e) if e.code() == E_ACCESSDENIED => w.elevated_unreadable = true,
                Err(_) => w.incomplete = true,
            }
            *keys = new_keys;
            return found;
        }
    }

    /// Fast direct reader for classic Win32 control trees (`Static`/`#32770` containing only
    /// `Button`, `Edit`, `Static`, `ListBox`, `ComboBox`). Returns `None` to fall back to UIA on
    /// any unexpected error, timeout, or non-standard condition.
    fn try_read_win32(&mut self, h: HWND, w: &mut Window, index: u32, keys: &mut HashSet<String>) -> Option<Vec<Raw>> {
        let mut cx = Ctx {
            w,
            index,
            found: vec![],
            keys: keys.clone(),
            sparse_document: false,
            incomplete: false,
            budget_hit: false,
            skipped_gone: 0,
            started: Instant::now(),
            nodes: 0,
        };
        let clip = R { x: cx.w.bounds.unwrap_or_default().x, ..rect_of(cx.w) };
        let focus = win32_fast::focused_hwnd(h)?;

        if self.walk_win32_children(h, 0, "", clip, focus, &mut cx).is_err() {
            return None;
        }

        if cx.found.is_empty() { return None; }

        // Read non-client TitleBar through UIA in a single cached subtree request, after
        // client children to match UIA's tree ordering.
        let tb = unsafe { self.uia.ElementFromHandle(h) }
            .and_then(|root| unsafe { root.FindFirstBuildCache(TreeScope_Children, &self.titlebar_cond, &self.subtree_cache) });
        match tb {
            Ok(titlebar) => {
                if self.walk_children(&[titlebar], 0, "", clip, false, None, Some(("", 0)), &mut cx).is_err() {
                    return None;
                }
            }
            Err(e) if e.code() == E_POINTER || e.code().is_ok() => {}
            Err(_) => return None,
        }
        let (found, new_keys, incomplete, budget_hit) = (cx.found, cx.keys, cx.incomplete, cx.budget_hit);
        if w.pid == 0 || native::pid(h) != w.pid || native::class_name(h) != w.class_name
            || win32_fast::focused_hwnd(h)? != focus || cx.skipped_gone != 0
            || w.bounds != Some(native::rect(h).proto())
        {
            return None;
        }
        w.framework_id = "Win32".into();
        w.incomplete = incomplete;
        w.read_error.clear();
        if budget_hit {
            w.read_error = "Win32 tree read budget reached".into();
        } else if incomplete {
            w.read_error = "Win32 tree depth limit reached".into();
        }
        *keys = new_keys;
        Some(found)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_win32_children(&mut self, parent: HWND, depth: usize, path: &str, clip: R, focus: HWND, cx: &mut Ctx) -> Result<(), ()> {
        if depth >= 64 {
            cx.incomplete = true;
            return Ok(());
        }
        let mut last_text = String::new();

        let mut sibling = 0usize;
        let mut child = unsafe { GetWindow(parent, GW_CHILD) }.unwrap_or_default();
        while !child.is_invalid() {
            if cx.started.elapsed() >= Duration::from_secs(5) {
                cx.incomplete = true;
                cx.budget_hit = true;
                return Ok(());
            }
            if !unsafe { IsWindowVisible(child) }.as_bool() {
                child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
                continue;
            }
            if cx.nodes >= 4000 || cx.started.elapsed() >= Duration::from_secs(5) {
                cx.incomplete = true;
                cx.budget_hit = true;
                return Ok(());
            }
            cx.nodes += 1;

            let cls = native::class_name(child);
            if !win32_fast::is_standard_child_class(&cls) {
                return Err(());
            }
            let style = win32_fast::style_u32(child);
            if style == 0 || native::pid(child) != cx.w.pid || unsafe { GetParent(child) }.ok() != Some(parent) {
                return Err(());
            }
            // UIA owns virtual rows, localized drop-down buttons and password masking.
            // LB_GETTEXT and CB_GETLBTEXT have no destination-length parameter.
            if matches!(cls.as_str(), "ComboBox" | "ListBox") || (cls == "Edit" && win32_fast::is_password_edit(style)) {
                let cached = unsafe { self.uia.ElementFromHandleBuildCache(child, &self.subtree_cache) }.map_err(|_| ())?;
                cx.nodes -= 1;
                self.walk_children(&[cached], depth, path, clip, false, None, Some((&last_text, sibling)), cx).map_err(|_| ())?;
                sibling += 1;
                child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
                continue;
            }
            let enabled = unsafe { IsWindowEnabled(child) }.as_bool();
            let focused = !focus.is_invalid() && child == focus;
            let raw_bounds = native::rect(child);
            let clipped = clip_rect(raw_bounds, clip);
            let auto_id = win32_fast::control_id_string(child);
            let mut e = Element {
                automation_id: auto_id,
                class_name: cls.clone(),
                framework_id: "Win32".into(),
                ancestor_path: path.to_string(),
                enabled,
                focused,
                window: cx.index,
                bounds: Some(clipped.proto()),
                ..Default::default()
            };
            let actionable;

            match cls.as_str() {
                "Static" => {
                    e.role = "text".into();
                    e.name = trim(&win32_fast::window_text(child).ok_or(())?, 200);
                    e.keyboard_focusable = win32_fast::has_tabstop(style);
                    if !e.name.is_empty() {
                        last_text = e.name.clone();
                    }
                    actionable = false;
                }
                "Button" => {
                    let text = trim(&win32_fast::window_text(child).ok_or(())?, 200);
                    e.name = text;
                    match win32_fast::classify_button(style) {
                        win32_fast::ButtonKind::GroupBox => {
                            e.role = "group".into();
                            e.keyboard_focusable = true;
                            actionable = false;
                        }
                        win32_fast::ButtonKind::CheckBox => {
                            e.role = "check box".into();
                            e.keyboard_focusable = win32_fast::has_tabstop(style);
                            e.actions.push("invoke".into());
                            e.actions.push("toggle".into());
                            e.value = match win32_fast::button_check_state(child).ok_or(())? {
                                0 => "off",
                                1 => "on",
                                _ => "indeterminate",
                            }
                            .into();
                            actionable = enabled;
                        }
                        win32_fast::ButtonKind::RadioButton => {
                            e.role = "radio button".into();
                            e.keyboard_focusable = win32_fast::has_tabstop(style);
                            e.actions.push("invoke".into());
                            e.actions.push("select".into());
                            e.selected = win32_fast::button_check_state(child).ok_or(())? == 1;
                            actionable = enabled;
                        }
                        win32_fast::ButtonKind::Push { default_btn } => {
                            e.role = "button".into();
                            e.keyboard_focusable = win32_fast::has_tabstop(style);
                            e.actions.push("invoke".into());
                            if default_btn {
                                e.hints.push("Enter triggers this".into());
                            }
                            actionable = enabled;
                        }
                    }
                }
                "Edit" => {
                    e.role = "edit".into();
                    e.read_only = win32_fast::is_readonly_edit(style);
                    e.keyboard_focusable = win32_fast::has_tabstop(style);
                    if !e.read_only {
                        e.actions.push("value".into());
                    }
                    let text = win32_fast::window_text(child).ok_or(())?;
                    e.value = trim(&text, MAX_VALUE);
                    if !last_text.is_empty() {
                        e.name = trim(&last_text, 200);
                    }
                    actionable = enabled && (!e.actions.is_empty() || e.keyboard_focusable);
                }
                _ => return Err(()),
            }

            let role_str = e.role.clone();
            let seg = format!("{role_str}:{}", if e.automation_id.is_empty() { &e.class_name } else { &e.automation_id });
            let child_path = if path.is_empty() { seg } else { format!("{path}/{seg}") };
            (e.key, e.id) = self.key(format!("{role_str}|{}|{}|{path}", e.automation_id, e.name), sibling, &mut cx.keys);
            common_hints(&mut e, cx.w.kind(), &cx.w.class_name);
            let context = if !actionable && !e.name.is_empty() && matches!(role_str.as_str(), "text" | "status bar" | "header" | "title bar" | "group") {
                format!("{role_str}: {}", trim(&e.name, 160))
            } else {
                String::new()
            };
            let bounds_ok = clipped.w > 0 || e.focused;
            if bounds_ok {
                cx.found.push(Raw { e, kind: cx.w.kind(), actionable, context, busy: false, content: None });
            }

            // Always walk any child HWNDs (never skip valid children).
            let first_grand = unsafe { GetWindow(child, GW_CHILD) }.unwrap_or_default();
            if !first_grand.is_invalid() {
                self.walk_win32_children(child, depth + 1, &child_path, clipped, focus, cx)?;
            }

            sibling += 1;
            child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_children(&mut self, children: &[El], depth: usize, path: &str, clip: R, in_list: bool, content: Option<R>, cached: Option<(&str, usize)>, cx: &mut Ctx) -> windows::core::Result<()> {
        if depth >= 64 {
            cx.incomplete = true;
            return Ok(());
        }
        let (label, offset) = cached.unwrap_or_default();
        let mut last_text = label.to_owned();
        for (sibling, child) in children.iter().enumerate() {
            if cx.nodes >= 4000 || cx.started.elapsed() >= Duration::from_secs(5) {
                cx.incomplete = true;
                cx.budget_hit = true;
                return Ok(());
            }
            cx.nodes += 1;
            // `child` already has all PROPS cached from its parent's BuildUpdatedCache.
            let role = role(child);
            // Providers can expose children even under apparent leaf controls.
            let grandkids = if cached.is_some() { kids(child)? } else {
                let holder = match unsafe { child.BuildUpdatedCache(&self.child_cache) } {
                    Ok(v) => v,
                    Err(err) if transient_gone(&err) => {
                        cx.incomplete = true;
                        cx.skipped_gone += 1;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                match kids(&holder) {
                    Ok(v) => v,
                    Err(err) if transient_gone(&err) => {
                        cx.incomplete = true;
                        cx.skipped_gone += 1;
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            };
            let row = in_list || (content.is_some() && role != "header");
            let row_clip = match content {
                Some(v) if role != "header" => v,
                _ => clip,
            };
            let raw = match self.describe(child, &role, &grandkids, path, row_clip, row, &last_text, sibling + offset, cx) {
                Ok(v) => v,
                Err(err) if transient_gone(&err) => {
                    cx.incomplete = true;
                    cx.skipped_gone += 1;
                    continue;
                }
                Err(err) => return Err(err),
            };
            let mut child_clip = row_clip;
            if role == "document" && raw.e.framework_id == "Chrome" {
                child_clip = rect(raw.e.bounds);
                if grandkids.is_empty() {
                    cx.sparse_document = true;
                }
            }
            if role == "text" && !raw.e.name.is_empty() {
                last_text = raw.e.name.clone();
            }
            let seg = format!("{role}:{}", if raw.e.automation_id.is_empty() { &raw.e.class_name } else { &raw.e.automation_id });
            let child_path = if path.is_empty() { seg } else { format!("{path}/{seg}") };
            let raw_content = raw.content;
            if rect(raw.e.bounds).w > 0 || raw.e.focused {
                cx.found.push(raw);
            }
            if !grandkids.is_empty()
                && let Err(err) = self.walk_children(&grandkids, depth + 1, &child_path, child_clip, row, raw_content, cached.map(|_| ("", 0)), cx)
            {
                if transient_gone(&err) {
                    cx.incomplete = true;
                    cx.skipped_gone += 1;
                    continue;
                }
                return Err(err);
            }
        }
        Ok(())
    }

    fn key(&mut self, base: String, sibling: usize, keys: &mut HashSet<String>) -> (String, u32) {
        let mut key = hash(&base);
        if !keys.insert(key.clone()) {
            key = hash(&format!("{key}#{sibling}"));
            keys.insert(key.clone());
        }
        let id = *self.ids.entry(key.clone()).or_insert_with(|| {
            self.next_id += 1;
            self.next_id - 1
        });
        (key, id)
    }

    #[allow(clippy::too_many_arguments)]
    fn describe(&mut self, c: &El, role: &str, grandkids: &[El], path: &str, clip: R, in_list: bool, last_text: &str, sibling: usize, cx: &mut Ctx) -> windows::core::Result<Raw> {
        let mut e = Element {
            role: role.to_string(),
            automation_id: s(c, UIA_AutomationIdPropertyId),
            class_name: s(c, UIA_ClassNamePropertyId),
            framework_id: s(c, UIA_FrameworkIdPropertyId),
            ancestor_path: path.to_string(),
            enabled: b(c, UIA_IsEnabledPropertyId),
            focused: b(c, UIA_HasKeyboardFocusPropertyId),
            keyboard_focusable: b(c, UIA_IsKeyboardFocusablePropertyId),
            password: b(c, UIA_IsPasswordPropertyId),
            window: cx.index,
            bounds: Some(if in_list { visible_row(bounds(c), clip) } else { clip_rect(bounds(c), clip) }.proto()),
            ..Default::default()
        };
        e.name = name_of(c, role, last_text);
        if b(c, UIA_IsInvokePatternAvailablePropertyId) || !s(c, UIA_LegacyIAccessibleDefaultActionPropertyId).is_empty() {
            e.actions.push("invoke".into());
        }
        if b(c, UIA_IsValuePatternAvailablePropertyId) {
            e.read_only = b(c, UIA_ValueIsReadOnlyPropertyId);
            if !e.read_only {
                e.actions.push("value".into());
            }
        }
        let has_toggle = b(c, UIA_IsTogglePatternAvailablePropertyId);
        let has_select = b(c, UIA_IsSelectionItemPatternAvailablePropertyId);
        let has_expand = b(c, UIA_IsExpandCollapsePatternAvailablePropertyId);
        let has_scroll = b(c, UIA_IsScrollPatternAvailablePropertyId);
        for (present, a) in [(has_toggle, "toggle"), (has_select, "select"), (has_expand, "expand"), (has_scroll, "scroll")] {
            if present {
                e.actions.push(a.into());
            }
        }
        e.value = value_of(c, &e, has_toggle, has_expand);
        e.selected = has_select && b(c, UIA_SelectionItemIsSelectedPropertyId);
        e.expanded = has_expand && matches!(i(c, UIA_ExpandCollapseExpandCollapseStatePropertyId), 1 | 2);
        (e.key, e.id) = self.key(format!("{role}|{}|{}|{path}", e.automation_id, e.name), sibling, &mut cx.keys);

        let mut content = None;
        let mut rows_shown = 0;
        let is_list = LISTS.contains(&role);
        if is_list {
            let list: Vec<(String, R)> = grandkids.iter().map(|k| (self::role(k), bounds(k))).collect();
            content = content_viewport(rect(e.bounds), &list);
            if let Some(v) = content {
                rows_shown = visible_rows(&list, v);
            }
        }
        common_hints(&mut e, cx.w.kind(), &cx.w.class_name);
        if i(c, UIA_LegacyIAccessibleStatePropertyId) & 0x100 != 0 {
            e.hints.push("Enter triggers this".into());
        }
        if is_list
            && b(c, UIA_ScrollVerticallyScrollablePropertyId)
            && let Some(pct) = f(c, UIA_ScrollVerticalScrollPercentPropertyId)
            && pct < 99.5
        {
            e.hints.push(list_shown(rows_shown, pct));
        }
        let mut actionable = !e.actions.is_empty() || (e.keyboard_focusable && INTERACTIVE.contains(&role));
        if matches!(role, "list" | "tree" | "data grid") {
            actionable = !e.hints.is_empty() || e.focused;
        }
        let actionable = actionable && e.enabled;
        let context = if !actionable && !e.name.is_empty() && matches!(role, "text" | "status bar" | "header" | "title bar" | "group") {
            format!("{role}: {}", trim(&e.name, 160))
        } else {
            String::new()
        };
        let busy = role == "progress bar" && !b(c, UIA_IsRangeValuePatternAvailablePropertyId);
        Ok(Raw { e, kind: cx.w.kind(), actionable, context, busy, content })
    }

    fn read_java(&mut self, h: HWND, w: &mut Window, index: u32, keys: &mut HashSet<String>) -> Vec<Raw> {
        w.framework_id = "Java".into();
        let Some((vm, root)) = java::root(h) else {
            w.incomplete = true;
            return vec![];
        };
        let mut cx = Ctx { w, index, found: vec![], keys: std::mem::take(keys), sparse_document: false, incomplete: false, budget_hit: false, skipped_gone: 0, started: Instant::now(), nodes: 0 };
        let mut budget = 3000;
        match java::info(vm, root).and_then(|info| java::children(vm, root, info.children_count, false)) {
            Some(kids) => {
                let clip = rect_of(cx.w);
                self.walk_java(vm, kids, "", "", clip, &mut cx, &mut budget);
            }
            None => cx.incomplete = true,
        }
        java::release(vm, root);
        let (found, incomplete) = (cx.found, cx.incomplete || budget < 0);
        *keys = cx.keys;
        w.incomplete = incomplete;
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_java(&mut self, vm: i32, kids: Vec<i64>, parent_role: &str, path: &str, clip: R, cx: &mut Ctx, budget: &mut i32) {
        let mut last_text = String::new();
        for (sibling, c) in kids.into_iter().enumerate() {
            self.java_child(vm, c, sibling, parent_role, path, clip, &mut last_text, cx, budget);
            java::release(vm, c);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn java_child(&mut self, vm: i32, c: i64, sibling: usize, parent_role: &str, path: &str, clip: R, last_text: &mut String, cx: &mut Ctx, budget: &mut i32) {
        *budget -= 1;
        if *budget < 0 {
            return;
        }
        let Some(info) = java::info(vm, c) else { return };
        let states_text = info.states_en_us();
        let states: HashSet<&str> = states_text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        if !states.contains("showing") {
            return;
        }
        let bounds = clip_rect(R::new(info.x, info.y, info.width, info.height), clip);
        let role_en = info.role_en_us();
        let mut role = java_role(&role_en, states.contains("editable"));
        if parent_role == "list" && role == Some("text") {
            role = Some("list item");
        }
        let list_like = matches!(role, Some("list" | "table" | "tree"));
        let grand = if role_en == "scroll bar" {
            vec![]
        } else {
            java::children(vm, c, info.children_count, list_like).unwrap_or_else(|| {
                cx.incomplete = true;
                vec![]
            })
        };
        if let Some(role) = role {
            let mut raw = self.describe_java(vm, c, &info, role, &states, path, bounds, last_text, sibling, cx);
            if list_like && !grand.is_empty() && (grand.len() as i32) < info.children_count {
                let first = java::info(vm, grand[0]).map_or(1, |a| a.index_in_parent + 1);
                raw.e.hints.push(format!("items {first}ÃƒÂ¢Ã¢â€šÂ¬Ã¢â‚¬Å“{} shown of {}, list continues", first + grand.len() as i32 - 1, info.children_count));
                raw.actionable = raw.e.enabled;
            }
            if role == "text" && !raw.e.name.is_empty() {
                *last_text = raw.e.name.clone();
            }
            if bounds.w > 0 || raw.e.focused {
                cx.found.push(raw);
            }
        }
        let child_clip = if role_en == "viewport" { bounds } else { clip };
        let child_path = if path.is_empty() { role_en.clone() } else { format!("{path}/{role_en}") };
        self.walk_java(vm, grand, role.unwrap_or(""), &child_path, child_clip, cx, budget);
    }

    #[allow(clippy::too_many_arguments)]
    fn describe_java(&mut self, vm: i32, c: i64, info: &java::ContextInfo, role: &str, st: &HashSet<&str>, path: &str, bounds: R, last_text: &str, sibling: usize, cx: &mut Ctx) -> Raw {
        let role_en = info.role_en_us();
        let mut e = Element {
            role: role.into(),
            class_name: role_en.clone(),
            framework_id: "Java".into(),
            ancestor_path: path.into(),
            enabled: st.contains("enabled"),
            focused: st.contains("focused"),
            keyboard_focusable: st.contains("focusable"),
            password: role_en == "password text",
            selected: st.contains("selected"),
            expanded: st.contains("expanded"),
            window: cx.index,
            bounds: Some(bounds.proto()),
            ..Default::default()
        };
        let name = info.name();
        e.name = trim(
            &if !name.is_empty() {
                name
            } else if matches!(role, "edit" | "combo box" | "spinner") && !last_text.is_empty() {
                last_text.to_string()
            } else {
                info.description()
            },
            200,
        );
        let editable = st.contains("editable");
        if info.accessible_action != 0 && !matches!(role, "edit" | "text" | "list" | "table" | "tree") {
            e.actions.push("invoke".into());
        }
        if role == "edit" {
            e.read_only = !editable;
            if editable {
                e.actions.push("value".into());
            }
        }
        if matches!(role_en.as_str(), "check box" | "toggle button" | "check box menu item") {
            e.actions.push("toggle".into());
        }
        if matches!(role, "radio button" | "list item" | "tab item") {
            e.actions.push("select".into());
        }
        if role == "combo box" || role_en == "menu" {
            e.actions.push("expand".into());
        }
        if e.password {
            e.value = if java::text_length(vm, c) > 0 { "filled" } else { "empty" }.into();
        } else if e.actions.iter().any(|a| a == "toggle") {
            e.value = if st.contains("checked") { "on" } else { "off" }.into();
        } else if matches!(role, "edit" | "combo box") && info.accessible_text != 0 {
            e.value = trim(&java::text(vm, c, MAX_VALUE as i32 + 1), MAX_VALUE);
        }
        (e.key, e.id) = self.key(format!("{role}||{}|{path}", e.name), sibling, &mut cx.keys);
        common_hints(&mut e, cx.w.kind(), &cx.w.class_name);
        let mut actionable = !e.actions.is_empty() || (e.keyboard_focusable && INTERACTIVE.contains(&role));
        if matches!(role, "list" | "tree" | "table") {
            actionable = e.focused;
        }
        let actionable = actionable && e.enabled;
        let context = if !actionable && !e.name.is_empty() && matches!(role, "text" | "status bar") { format!("{role}: {}", trim(&e.name, 160)) } else { String::new() };
        let busy = role == "progress bar" && st.contains("indeterminate");
        Raw { e, kind: cx.w.kind(), actionable, context, busy, content: None }
    }
}

fn rect(r: Option<ludius_proto::v1::Rect>) -> R {
    r.map_or_else(R::default, |r| R::new(r.x, r.y, r.width, r.height))
}

fn rect_of(w: &Window) -> R {
    rect(w.bounds)
}

fn clip_rect(a: R, b: R) -> R {
    clip(a, b)
}

fn name_of(c: &El, role: &str, last_text: &str) -> String {
    let name = s(c, UIA_NamePropertyId);
    if !name.is_empty() {
        return trim(&name, 200);
    }
    if let Ok(l) = unsafe { c.CachedLabeledBy() }
        && let Ok(n) = unsafe { l.CurrentName() }
        && !n.is_empty()
    {
        return trim(&n.to_string(), 200);
    }
    let name = s(c, UIA_LegacyIAccessibleNamePropertyId);
    if !name.is_empty() {
        return trim(&name, 200);
    }
    if matches!(role, "edit" | "combo box" | "spinner") && !last_text.is_empty() {
        return trim(last_text, 200);
    }
    trim(&s(c, UIA_HelpTextPropertyId), 200)
}

fn value_of(c: &El, e: &Element, has_toggle: bool, has_expand: bool) -> String {
    let v = s(c, UIA_ValueValuePropertyId);
    if e.password {
        return if !v.is_empty() || !s(c, UIA_LegacyIAccessibleValuePropertyId).is_empty() { "filled" } else { "empty" }.into();
    }
    if !v.is_empty() {
        return trim(&v, MAX_VALUE);
    }
    if has_toggle {
        return match i(c, UIA_ToggleToggleStatePropertyId) {
            0 => "off",
            1 => "on",
            _ => "indeterminate",
        }
        .into();
    }
    if b(c, UIA_IsRangeValuePatternAvailablePropertyId)
        && let Some(d) = f(c, UIA_RangeValueValuePropertyId)
    {
        return short_number(d);
    }
    if has_expand {
        return if matches!(i(c, UIA_ExpandCollapseExpandCollapseStatePropertyId), 1 | 2) { "expanded" } else { "collapsed" }.into();
    }
    String::new()
}

#[allow(dead_code)]
fn bstr(b: &BSTR) -> String {
    b.to_string()
}

#[cfg(test)]
pub(crate) use tests::compare_win32_vs_uia;

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

    #[test]
    fn long_chat_keeps_focus_editor_and_ordinary_controls_before_reactions() {
        let control = |role: &str, name: &str| Raw {
            e: Element { role: role.into(), name: name.into(), ..Default::default() },
            kind: Kind::Foreground, actionable: true, context: String::new(), busy: false, content: None,
        };
        let mut page: Vec<_> = (0..CAP + 40).map(|_| control("button", "Add reaction")).collect();
        page[3].e.focused = true;
        page.push(control("button", "Send"));
        page.push(control("edit", "Message"));
        let order = ranked_actions(&page, false);
        assert_eq!(&order[..4], &[3, CAP + 41, CAP + 40, 0]);
        assert_eq!(ranked_actions(&page, true), vec![3]);
    }

    #[test]
    fn unqueryable_pid_counts_as_elevated_for_honesty() {
        let (name, elevated) = native::process_info(u32::MAX, true);
        assert!(name.is_empty());
        assert!(elevated, "unknown process must count as elevated when uiAccess is false");
        let (_, elevated_with_uiaccess) = native::process_info(u32::MAX, false);
        assert!(!elevated_with_uiaccess);
    }

    #[test]
    fn invalid_hwnd_is_reported_incomplete_with_read_error() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let uia: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let mut snapper = Snapshotter::new(uia, true).unwrap();
        let mut w = Window::default();
        let mut keys = HashSet::new();
        let found = snapper.read_window(HWND(0xDEAD as *mut _), &mut w, 0, &mut keys);
        assert!(found.is_empty());
        assert!(w.incomplete, "unreadable window must be marked incomplete, never empty");
        assert!(!w.read_error.is_empty(), "unreadable window must record read_error");
    }

    pub(crate) fn compare_win32_vs_uia(hwnd: HWND) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let uia: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.unwrap();
        let mut s_fast = Snapshotter::new(uia.clone(), true).unwrap();
        let mut s_uia = Snapshotter::new(uia, true).unwrap();
        let entry = WinEntry {
            hwnd,
            kind: Kind::Foreground,
            class_name: Some(native::class_name(hwnd)),
            title: Some(native::title(hwnd)),
            pid: Some(native::pid(hwnd)),
            rect: Some(native::rect(hwnd)),
            owner: None,
        };
        let mut pid_cache = HashMap::new();
        let mut w_fast = s_fast.describe_window(&entry, &mut pid_cache);
        let mut w_uia = s_uia.describe_window(&entry, &mut pid_cache);
        let mut k_fast = HashSet::new();
        let mut k_uia = HashSet::new();
        let r_fast = s_fast.try_read_win32(hwnd, &mut w_fast, 0, &mut k_fast).expect("win32 eligible");
        let r_uia = s_uia.read_window_uia(hwnd, &mut w_uia, 0, &mut k_uia);

        assert_eq!(w_fast.framework_id, w_uia.framework_id);
        assert_eq!(w_fast.incomplete, w_uia.incomplete);
        assert_eq!(w_fast.read_error, w_uia.read_error);
        assert_eq!(r_fast.len(), r_uia.len());
        for (i, (a, b)) in r_fast.iter().zip(&r_uia).enumerate() {
            assert_eq!(a.e, b.e, "element {i}");
            assert_eq!(a.actionable, b.actionable);
            assert_eq!(a.context, b.context);
            assert_eq!(a.busy, b.busy);
        }
    }
}

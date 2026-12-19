//! Settle: the UI is quiet when no UIA event and no new desktop frame arrived for `quiet_ms`.
use crate::{native, watchdog};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{IUnknown, Interface, Ref, Result, implement};

pub fn now() -> u64 {
    unsafe { GetTickCount64() }
}

#[implement(IUIAutomationEventHandler, IUIAutomationStructureChangedEventHandler, IUIAutomationPropertyChangedEventHandler, IUIAutomationFocusChangedEventHandler)]
struct Hits(Arc<AtomicU64>);

impl Hits {
    fn hit(&self) -> Result<()> {
        self.0.store(now(), Ordering::Relaxed);
        Ok(())
    }
}

impl IUIAutomationEventHandler_Impl for Hits_Impl {
    fn HandleAutomationEvent(&self, _: Ref<IUIAutomationElement>, _: UIA_EVENT_ID) -> Result<()> {
        self.hit()
    }
}
impl IUIAutomationStructureChangedEventHandler_Impl for Hits_Impl {
    fn HandleStructureChangedEvent(&self, _: Ref<IUIAutomationElement>, _: StructureChangeType, _: *const windows::Win32::System::Com::SAFEARRAY) -> Result<()> {
        self.hit()
    }
}
impl IUIAutomationPropertyChangedEventHandler_Impl for Hits_Impl {
    fn HandlePropertyChangedEvent(&self, _: Ref<IUIAutomationElement>, _: UIA_PROPERTY_ID, _: &VARIANT) -> Result<()> {
        self.hit()
    }
}
impl IUIAutomationFocusChangedEventHandler_Impl for Hits_Impl {
    fn HandleFocusChangedEvent(&self, _: Ref<IUIAutomationElement>) -> Result<()> {
        self.hit()
    }
}

pub struct Settle {
    uia: IUIAutomation2,
    last: Arc<AtomicU64>,
    pixels: Arc<AtomicBool>,
    events: IUIAutomationEventHandler,
    structure: IUIAutomationStructureChangedEventHandler,
    property: IUIAutomationPropertyChangedEventHandler,
    focus: IUIAutomationFocusChangedEventHandler,
    globals: bool,
    tracked: Option<IUIAutomationElement>,
    tracked_hwnd: HWND,
    tracked_excel: bool,
}

impl Settle {
    pub fn new(uia: IUIAutomation2) -> Result<Settle> {
        let last = Arc::new(AtomicU64::new(now()));
        let unk: IUnknown = Hits(last.clone()).into();
        let mut s = Settle {
            uia,
            last,
            pixels: Arc::new(AtomicBool::new(false)),
            events: unk.cast()?,
            structure: unk.cast()?,
            property: unk.cast()?,
            focus: unk.cast()?,
            globals: false,
            tracked: None,
            tracked_hwnd: HWND::default(),
            tracked_excel: false,
        };
        s.set_globals(true);
        let (pixels, last) = (s.pixels.clone(), s.last.clone());
        std::thread::Builder::new().name("dxgi".into()).spawn(move || pixel_loop(&pixels, &last)).map_err(|_| windows::core::Error::empty())?;
        Ok(s)
    }

    pub fn pixel_settle(&self) -> bool {
        self.pixels.load(Ordering::Relaxed)
    }

    /// The window that earned the quiet interval must still own the foreground after collection.
    pub fn same_foreground(&self, observed: Option<i64>) -> bool {
        observed == Some(self.tracked_hwnd.0 as i64) && unsafe { GetForegroundWindow() } == self.tracked_hwnd
    }

    fn monitored(&self) -> bool {
        if self.tracked_hwnd.is_invalid() {
            false
        } else if self.tracked_excel {
            self.pixel_settle()
        } else {
            self.tracked.is_some() || self.pixel_settle()
        }
    }

    fn hit(&self) {
        self.last.store(now(), Ordering::Relaxed);
    }

    fn set_globals(&mut self, on: bool) {
        if on == self.globals {
            return;
        }
        watchdog::step(if on { "settle: add handlers" } else { "settle: remove handlers" });
        let r = unsafe {
            if on {
                let root = self.uia.GetRootElement();
                self.uia.AddFocusChangedEventHandler(None, &self.focus).and(root).and_then(|root| {
                    for id in [UIA_Window_WindowOpenedEventId, UIA_MenuOpenedEventId, UIA_MenuClosedEventId] {
                        self.uia.AddAutomationEventHandler(id, &root, TreeScope_Subtree, None, &self.events)?;
                    }
                    Ok(())
                })
            } else {
                self.uia.RemoveAllEventHandlers()
            }
        };
        if r.is_ok() {
            self.globals = on;
        }
    }

    /// Follows the foreground window: structure and property events from its subtree count as changes.
    fn track(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        if fg == self.tracked_hwnd {
            return;
        }
        if let Some(t) = self.tracked.take() {
            watchdog::step("settle: untrack");
            unsafe {
                let _ = self.uia.RemoveStructureChangedEventHandler(&t, &self.structure);
                let _ = self.uia.RemovePropertyChangedEventHandler(&t, &self.property);
            }
        }
        self.tracked_hwnd = fg;
        self.tracked_excel = false;
        if fg.is_invalid() {
            return;
        }
        // Excel floods UIA events; settle on pixels alone there.
        let excel = native::process_name(native::pid(fg)).eq_ignore_ascii_case("EXCEL.EXE");
        self.tracked_excel = excel;
        self.set_globals(!excel);
        if excel {
            self.hit();
            return;
        }
        watchdog::step(&format!("settle: track {}", native::class_name(fg)));
        let props = [
            UIA_NamePropertyId,
            UIA_ValueValuePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_ExpandCollapseExpandCollapseStatePropertyId,
            UIA_SelectionItemIsSelectedPropertyId,
        ];
        let tracked = unsafe {
            self.uia.ElementFromHandle(fg).and_then(|t| {
                self.uia.AddStructureChangedEventHandler(&t, TreeScope_Subtree, None, &self.structure)?;
                self.uia.AddPropertyChangedEventHandlerNativeArray(&t, TreeScope_Subtree, None, &self.property, &props)?;
                Ok(t)
            })
        };
        self.tracked = tracked.ok();
        self.hit();
    }

    pub fn wait(&mut self, quiet_ms: u32, timeout_ms: u32) -> (bool, u32) {
        let start = now();
        loop {
            self.track();
            let current = now();
            let last_event = self.last.load(Ordering::Relaxed);
            let last_input = native::last_input_tick(current);
            match settle_step(start, current, last_event, last_input, self.monitored(), quiet_ms, timeout_ms) {
                SettleStep::Settled(ms) => return (true, ms),
                SettleStep::TimedOut(ms) => return (false, ms),
                SettleStep::Sleep(delay) => std::thread::sleep(Duration::from_millis(delay)),
            }
        }
    }
}

/// Minimum dwell even when the screen was already quiet before `wait()`, so an in-flight
/// hypervisor mouse/keyboard packet has time to reach `win32k` (`GetLastInputInfo`) or fire UIA/DXGI.
pub(crate) const MIN_DWELL_MS: u64 = 45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettleStep {
    Settled(u32),
    TimedOut(u32),
    Sleep(u64),
}

// Keep checking foreground changes at least every 25ms, but avoid a full extra poll
// when only a few milliseconds remain. Recheck both the HWND and event time after waking.
fn poll_delay(quiet_ms: u64, quiet: u64, min_dwell: u64, timeout_ms: u64, elapsed: u64) -> u64 {
    let need = quiet_ms.saturating_sub(quiet).max(min_dwell.saturating_sub(elapsed));
    25.min(need).min(timeout_ms.saturating_sub(elapsed))
}

/// Pure settle decision step.
///
/// Only trusts continuous quiet history when live UIA/DXGI monitoring is active AND
/// `GetLastInputInfo` succeeded; otherwise falls back to waiting a full `quiet_ms` from `start`.
pub(crate) fn settle_step(
    start: u64,
    now: u64,
    last_event: u64,
    last_input: Option<u64>,
    monitored: bool,
    quiet_ms: u32,
    timeout_ms: u32,
) -> SettleStep {
    let quiet_goal = quiet_ms as u64;
    let timeout = timeout_ms as u64;
    let elapsed = now.saturating_sub(start);
    let effective_last = match (monitored, last_input) {
        (true, Some(input)) => last_event.max(input),
        _ => last_event.max(start).max(last_input.unwrap_or(start)),
    };
    let quiet = now.saturating_sub(effective_last);
    let min_dwell = quiet_goal.min(MIN_DWELL_MS);
    if quiet >= quiet_goal && elapsed >= min_dwell {
        return SettleStep::Settled(elapsed as u32);
    }
    if elapsed >= timeout {
        return SettleStep::TimedOut(elapsed as u32);
    }
    SettleStep::Sleep(poll_delay(quiet_goal, quiet, min_dwell, timeout, elapsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_poll_respects_both_deadlines() {
        assert_eq!(poll_delay(300, 0, 45, 5000, 0), 25);
        assert_eq!(poll_delay(300, 297, 45, 5000, 500), 3);
        assert_eq!(poll_delay(300, 1, 45, 5000, 4999), 1);
        assert_eq!(poll_delay(300, 300, 45, 5000, 500), 0);
        assert_eq!(poll_delay(300, 500, 45, 5000, 40), 5);
    }

    #[test]
    fn already_quiet_monitored_screen_settles_after_min_dwell() {
        let start = 10_000;
        let last_event = 9_000;
        let last_input = Some(9_200);
        // At t=0, must still dwell for MIN_DWELL_MS so in-flight hypervisor input can land.
        assert_eq!(settle_step(start, start, last_event, last_input, true, 300, 5000), SettleStep::Sleep(25));
        assert_eq!(settle_step(start, start + 25, last_event, last_input, true, 300, 5000), SettleStep::Sleep(20));
        assert_eq!(settle_step(start, start + MIN_DWELL_MS, last_event, last_input, true, 300, 5000), SettleStep::Settled(MIN_DWELL_MS as u32));
    }

    #[test]
    fn recent_or_inflight_input_forces_full_quiet_wait() {
        let start = 10_000;
        let last_event = 9_000;
        // Input happened 100ms before wait(): must still wait remaining 200ms.
        assert_eq!(settle_step(start, start + 50, last_event, Some(start - 100), true, 300, 5000), SettleStep::Sleep(25));
        assert_eq!(settle_step(start, start + 200, last_event, Some(start - 100), true, 300, 5000), SettleStep::Settled(200));

        // In-flight input arrives at start + 20ms during MIN_DWELL_MS: must wait until start + 320ms.
        assert_eq!(settle_step(start, start + 45, last_event, Some(start + 20), true, 300, 5000), SettleStep::Sleep(25));
        assert_eq!(settle_step(start, start + 319, last_event, Some(start + 20), true, 300, 5000), SettleStep::Sleep(1));
        assert_eq!(settle_step(start, start + 320, last_event, Some(start + 20), true, 300, 5000), SettleStep::Settled(320));
    }

    #[test]
    fn unmonitored_or_unknown_input_falls_back_to_full_quiet_wait() {
        let start = 10_000;
        // Monitoring unavailable (e.g. UIA track failed and DXGI off): cannot trust stale quietness.
        assert_eq!(settle_step(start, start + 100, 9_000, Some(9_000), false, 300, 5000), SettleStep::Sleep(25));
        assert_eq!(settle_step(start, start + 300, 9_000, Some(9_000), false, 300, 5000), SettleStep::Settled(300));
        assert_eq!(settle_step(start, start + 300, 9_000, Some(start + 250), false, 300, 5000), SettleStep::Sleep(25));
        // GetLastInputInfo failed (None): cannot trust stale quietness.
        assert_eq!(settle_step(start, start + 100, 9_000, None, true, 300, 5000), SettleStep::Sleep(25));
        assert_eq!(settle_step(start, start + 300, 9_000, None, true, 300, 5000), SettleStep::Settled(300));
    }

    #[test]
    fn timeout_and_small_quiet_ms_handled_honestly() {
        let start = 10_000;
        // Continuous events until timeout -> TimedOut (settled=false).
        assert_eq!(settle_step(start, start + 5000, start + 4990, Some(9_000), true, 300, 5000), SettleStep::TimedOut(5000));
        // quiet_ms smaller than MIN_DWELL_MS clamps min_dwell to quiet_ms.
        assert_eq!(settle_step(start, start + 20, 9_000, Some(9_000), true, 20, 5000), SettleStep::Settled(20));
    }

    #[test]
    fn align_input_tick_handles_wrap_and_skew() {
        // Normal case: input 500ms ago.
        assert_eq!(native::align_input_tick(10_000, 9_500), 9_500);
        // 32-bit wrap-around: now just wrapped past 2^32.
        let now = (1u64 << 32) + 100;
        assert_eq!(native::align_input_tick(now, u32::MAX - 99), now - 200);
        // Sampling skew: dwTime 15ms ahead of GetTickCount64() -> clamp to now (never under-wait).
        assert_eq!(native::align_input_tick(10_000, 10_015), 10_000);
    }
}

fn duplicate() -> Result<IDXGIOutputDuplication> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut a = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        a += 1;
        let Ok(output) = (unsafe { adapter.EnumOutputs(0) }) else { continue };
        let output1: IDXGIOutput1 = output.cast()?;
        let mut device: Option<ID3D11Device> = None;
        unsafe {
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, Default::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, None)?;
        }
        let device = device.ok_or_else(windows::core::Error::empty)?;
        return unsafe { output1.DuplicateOutput(&device) };
    }
    Err(windows::core::Error::empty())
}

/// A presented desktop frame with changed regions counts as a change.
fn pixel_loop(pixels: &AtomicBool, last: &AtomicU64) {
    loop {
        if let Ok(dup) = duplicate() {
            pixels.store(true, Ordering::Relaxed);
            loop {
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut res = None;
                match unsafe { dup.AcquireNextFrame(100, &mut info, &mut res) } {
                    Ok(()) => {
                        if info.LastPresentTime != 0 && info.TotalMetadataBufferSize > 0 {
                            last.store(now(), Ordering::Relaxed);
                        }
                        drop(res);
                        if unsafe { dup.ReleaseFrame() }.is_err() {
                            break;
                        }
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                    Err(_) => break,
                }
            }
        }
        pixels.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(1));
    }
}

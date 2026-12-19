//! Local Windows UIA + Settle timing tests (read-only against a temporary in-process Win32 window).
use crate::{settle::Settle, snapshot};
use ludius_proto::v1::Snapshot;
use prost::Message;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation2};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

struct TestWindow {
    hwnd: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestWindow {
    /// Spawns a real Win32 window with `groups * 8` child controls (buttons, edits, checkboxes, labels, listboxes).
    fn spawn(groups: i32) -> Self {
        let (tx, rx) = mpsc::channel::<isize>();
        let thread = std::thread::spawn(move || {
            let class = HSTRING::from("STATIC");
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    &class,
                    &HSTRING::from("Ludius UIA Bench"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    40,
                    40,
                    1024,
                    768,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("CreateWindowExW");

            let button_cls = HSTRING::from("BUTTON");
            let edit_cls = HSTRING::from("EDIT");
            let static_cls = HSTRING::from("STATIC");
            let list_cls = HSTRING::from("LISTBOX");
            let combo_cls = HSTRING::from("COMBOBOX");

            for g in 0..groups {
                let y0 = 10 + (g % 8) * 85;
                let x0 = 10 + (g / 8) * 320;
                let grp = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        &button_cls,
                        &HSTRING::from(format!("Group {g}")),
                        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_GROUPBOX as u32),
                        x0,
                        y0,
                        300,
                        78,
                        Some(hwnd),
                        None,
                        None,
                        None,
                    )
                }
                .unwrap();

                let _ = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        &static_cls,
                        &HSTRING::from(format!("Label {g}")),
                        WS_CHILD | WS_VISIBLE,
                        8,
                        18,
                        60,
                        20,
                        Some(grp),
                        None,
                        None,
                        None,
                    )
                };
                let _ = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        &edit_cls,
                        &HSTRING::from(format!("value-{g}")),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                        72,
                        18,
                        100,
                        22,
                        Some(grp),
                        None,
                        None,
                        None,
                    )
                };
                for b in 0..4 {
                    let _ = unsafe {
                        CreateWindowExW(
                            WINDOW_EX_STYLE(0),
                            &button_cls,
                            &HSTRING::from(format!("Action {g}-{b}")),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                            8 + b * 70,
                            46,
                            66,
                            24,
                            Some(grp),
                            None,
                            None,
                            None,
                        )
                    };
                }
                let _ = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        &button_cls,
                        &HSTRING::from(format!("Check {g}")),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                        178,
                        18,
                        60,
                        22,
                        Some(grp),
                        None,
                        None,
                        None,
                    )
                };
                let _ = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        &combo_cls,
                        &HSTRING::from(""),
                        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                        242,
                        18,
                        50,
                        22,
                        Some(grp),
                        None,
                        None,
                        None,
                    )
                };
                if g % 4 == 0 {
                    let lb = unsafe {
                        CreateWindowExW(
                            WINDOW_EX_STYLE(0),
                            &list_cls,
                            &HSTRING::from(""),
                            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                            10,
                            700,
                            200,
                            50,
                            Some(hwnd),
                            None,
                            None,
                            None,
                        )
                    };
                    if let Ok(lb) = lb {
                        for item in 0..4 {
                            let text = HSTRING::from(format!("Row {g}-{item}"));
                            unsafe { SendMessageW(lb, LB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(text.as_ptr() as isize))) };
                        }
                    }
                }
            }

            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = tx.send(hwnd.0 as isize);

            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                if msg.message == WM_USER + 1 {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
        let raw = rx.recv().expect("window created");
        Self { hwnd: HWND(raw as *mut _), thread: Some(thread) }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_USER + 1, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn normalized_digest(s: &Snapshot) -> String {
    let mut norm = s.clone();
    norm.seq = 0;
    norm.guest_time_ms = 0;
    norm.settle_ms = 0;
    norm.cursor_x = 0;
    norm.cursor_y = 0;
    for w in &mut norm.windows {
        w.handle = 0;
        w.pid = 0;
    }
    // Other desktop applications can change their titles during the benchmark.
    norm.apps.retain(|w| w.pid == std::process::id());
    for w in &mut norm.apps {
        w.handle = 0;
        w.pid = 0;
    }
    let bytes = norm.encode_to_vec();
    use sha1::{Digest, Sha1};
    Sha1::digest(&bytes)[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len().saturating_sub(1)) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

static TEST_UIA_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn window_identity_and_stable_element_ids_across_snapshots() {
    let _guard = TEST_UIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let win = TestWindow::spawn(2);
    snapshot::FOREGROUND.store(win.hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let uia: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.unwrap();
    let mut snapper = snapshot::Snapshotter::new(uia, true).unwrap();

    let s1 = snapper.take();
    let s2 = snapper.take();
    snapshot::FOREGROUND.store(0, Ordering::Relaxed);

    let fg1 = s1.windows.iter().find(|w| w.kind == ludius_proto::v1::window::Kind::Foreground as i32).expect("fg1");
    let fg2 = s2.windows.iter().find(|w| w.kind == ludius_proto::v1::window::Kind::Foreground as i32).expect("fg2");
    assert_eq!(fg1.handle, win.hwnd.0 as i64);
    assert_eq!(fg1.title, "Ludius UIA Bench");
    assert_eq!(fg1.class_name, "Static");
    assert_eq!(fg1.pid, std::process::id());
    assert!(!fg1.process_name.is_empty());
    assert!(!fg1.incomplete && !fg1.no_tree && !fg1.unresponsive && !fg1.elevated_unreadable);
    assert!(s1.apps.iter().any(|a| a.handle == fg1.handle && a.title == fg1.title && a.process_name == fg1.process_name));
    assert_eq!(fg1, fg2);
    assert_eq!(normalized_digest(&s1), normalized_digest(&s2));
    assert!(!s1.elements.is_empty());
    for (a, b) in s1.elements.iter().zip(&s2.elements) {
        assert_eq!(a.id, b.id, "element id must stay stable across snapshots");
        assert_eq!(a.key, b.key, "element key must stay stable across snapshots");
    }
}

#[test]
#[ignore]
fn bench_uia_snapshot_and_settle() {
    let win = TestWindow::spawn(24);
    snapshot::FOREGROUND.store(win.hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let uia: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.unwrap();
    unsafe {
        let _ = uia.SetConnectionTimeout(2000);
        let _ = uia.SetTransactionTimeout(3000);
    }
    let mut snapper = snapshot::Snapshotter::new(uia.clone(), false).unwrap();

    // Warmup
    let first = snapper.take();
    let digest = normalized_digest(&first);
    let fg = first.windows.iter().find(|w| w.kind == ludius_proto::v1::window::Kind::Foreground as i32);
    assert!(fg.is_some(), "expected foreground test window");
    let fg = fg.unwrap();
    assert!(!fg.incomplete && !fg.no_tree && !fg.unresponsive, "foreground should be readable: {fg:?}");
    assert!(first.elements.len() >= 100, "expected >=100 elements, got {}", first.elements.len());

    let mut snap_ms = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let s = snapper.take();
        snap_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(normalized_digest(&s), digest, "snapshot output drifted between runs");
    }
    snap_ms.sort_by(|a, b| a.total_cmp(b));
    let snap_mean = snap_ms.iter().sum::<f64>() / snap_ms.len() as f64;

    println!(
        "BENCH_SNAPSHOT elements={} dropped={} windows={} digest={} min={:.2}ms med={:.2}ms mean={:.2}ms p90={:.2}ms max={:.2}ms",
        first.elements.len(),
        first.dropped_elements,
        first.windows.len(),
        digest,
        snap_ms[0],
        percentile(&snap_ms, 0.5),
        snap_mean,
        percentile(&snap_ms, 0.9),
        snap_ms[snap_ms.len() - 1],
    );
    // Settle benchmark: initial warm-up wait, then 5 already-quiet waits after 350ms idle.
    let mut settle = Settle::new(uia).unwrap();
    let _ = settle.wait(300, 5000);
    std::thread::sleep(Duration::from_millis(350));
    let mut settle_ms = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let (ok, reported) = settle.wait(300, 5000);
        let wall = t.elapsed().as_secs_f64() * 1000.0;
        assert!(ok, "expected settled");
        settle_ms.push((wall, reported));
    }

    snapshot::FOREGROUND.store(0, Ordering::Relaxed);
    let settle_walls: Vec<f64> = settle_ms.iter().map(|(w, _)| *w).collect();
    let settle_reps: Vec<u32> = settle_ms.iter().map(|(_, r)| *r).collect();
    println!(
        "BENCH_SETTLE_QUIET pixel_settle={} walls_ms={:?} reported_ms={:?}",
        settle.pixel_settle(),
        settle_walls.iter().map(|x| (x * 10.0).round() / 10.0).collect::<Vec<_>>(),
        settle_reps
    );
}

#[test]
fn win32_fast_matches_uia_on_test_window() {
    let _guard = TEST_UIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let win = TestWindow::spawn(24);
    snapshot::compare_win32_vs_uia(win.hwnd);
}

#[test]
fn win32_fast_never_skips_nested_children_or_non_standard_classes() {
    let _guard = TEST_UIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = mpsc::channel::<(isize, bool)>();
    let thread = std::thread::spawn(move || {
        let static_cls = HSTRING::from("STATIC");
        let edit_cls = HSTRING::from("EDIT");
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &static_cls,
                &HSTRING::from("Ludius Nested Child"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                40,
                40,
                400,
                200,
                None,
                None,
                None,
                None,
            )
        }
        .expect("parent window");
        // Nest an EDIT inside a child STATIC (apparent leaf class must still be descended).
        let container = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &static_cls,
                &HSTRING::from("Container"),
                WS_CHILD | WS_VISIBLE,
                10,
                10,
                300,
                80,
                Some(hwnd),
                None,
                None,
                None,
            )
        }
        .expect("static container");
        let _ = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &edit_cls,
                &HSTRING::from("nested-value"),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                10,
                30,
                180,
                24,
                Some(container),
                None,
                None,
                None,
            )
        }
        .expect("nested edit");
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let eligible_std = crate::win32_fast::is_eligible_window(hwnd, "Static");
        let _ = tx.send((hwnd.0 as isize, eligible_std));

        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            if msg.message == WM_USER + 1 {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    let (raw, eligible_std) = rx.recv().expect("created");
    let hwnd = HWND(raw as *mut _);
    assert!(eligible_std, "standard nested Static -> Edit window should be eligible");

    snapshot::FOREGROUND.store(raw, Ordering::Relaxed);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let uia: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.unwrap();
    let mut snapper = snapshot::Snapshotter::new(uia, true).unwrap();
    let snap = snapper.take();
    snapshot::FOREGROUND.store(0, Ordering::Relaxed);

    assert!(
        snap.elements.iter().any(|e| e.role == "edit" && e.value == "nested-value" && e.ancestor_path.contains("text:Static")),
        "nested EDIT under child STATIC must never be skipped: {:?}",
        snap.elements
    );

    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_USER + 1, WPARAM(0), LPARAM(0));
    }
    let _ = thread.join();
}

#[test]
fn win32_fast_rejects_non_standard_child_class() {
    let _guard = TEST_UIA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = mpsc::channel::<(isize, bool)>();
    let thread = std::thread::spawn(move || {
        let static_cls = HSTRING::from("STATIC");
        let scroll_cls = HSTRING::from("SCROLLBAR");
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &static_cls,
                &HSTRING::from("Ludius NonStd Child"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                40,
                40,
                300,
                160,
                None,
                None,
                None,
                None,
            )
        }
        .expect("parent window");
        let _ = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                &scroll_cls,
                &HSTRING::from(""),
                WS_CHILD | WS_VISIBLE,
                10,
                10,
                180,
                20,
                Some(hwnd),
                None,
                None,
                None,
            )
        }
        .expect("scrollbar child");
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let eligible = crate::win32_fast::is_eligible_window(hwnd, "Static");
        let _ = tx.send((hwnd.0 as isize, eligible));

        let mut msg = MSG::default();
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            if msg.message == WM_USER + 1 {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    let (raw, eligible) = rx.recv().expect("created");
    let hwnd = HWND(raw as *mut _);
    assert!(!eligible, "non-standard child class must fall back to UIA");
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_USER + 1, WPARAM(0), LPARAM(0));
    }
    let _ = thread.join();
}

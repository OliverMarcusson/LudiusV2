//! Fast direct Win32 reader for standard classic Win32 control trees.
//!
//! Only used when the root window and every descendant HWND belong to standard `user32`
//! control classes (`Button`, `Edit`, `Static`, `ListBox`, `ComboBox`). Any unknown class,
//! message timeout, or unreadable state falls back to UIA or surfaces as incomplete.
use crate::native;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

const MSG_TIMEOUT_MS: u32 = 500;
const MAX_CHECK_DEPTH: usize = 64;
const MAX_CHECK_NODES: usize = 4000;

/// Standard `user32` child control classes we can read directly without MSAA/UIA proxy overhead.
pub(crate) fn is_standard_child_class(cls: &str) -> bool {
    matches!(cls, "Button" | "Edit" | "Static" | "ListBox" | "ComboBox")
}

/// Top-level window classes allowed to enter the Win32 fast path.
/// Complex hosts (`Chrome_WidgetWin_1`, `HwndWrapper`, `CabinetWClass`, `Outlook`, `XLMAIN`, etc.)
/// always use the full UIA path.
pub(crate) fn is_eligible_root_class(cls: &str) -> bool {
    matches!(cls, "Static" | "#32770")
}

/// Returns `true` only if `root` and every descendant HWND (within depth/node bounds) use
/// standard Win32 classes. Never skips children to force eligibility.
pub(crate) fn is_eligible_window(root: HWND, root_class: &str) -> bool {
    if !is_eligible_root_class(root_class)
        || !unsafe { GetMenu(root) }.is_invalid()
        || style_u32(root) & (WS_VSCROLL | WS_HSCROLL).0 != 0
    {
        return false;
    }
    let mut nodes = 0usize;
    let mut stack = vec![(root, 0usize)];
    while let Some((parent, depth)) = stack.pop() {
        if depth >= MAX_CHECK_DEPTH {
            return false;
        }
        let mut child = unsafe { GetWindow(parent, GW_CHILD) }.unwrap_or_default();
        while !child.is_invalid() {
            nodes += 1;
            if nodes > MAX_CHECK_NODES {
                return false;
            }
            let cls = native::class_name(child);
            let style = style_u32(child);
            // Custom-drawn controls may expose a virtual accessibility tree.
            if !is_standard_child_class(&cls)
                || style == 0
                || (cls == "Button" && (style & BS_TYPEMASK as u32) > BS_AUTORADIOBUTTON as u32)
                || (cls == "Static" && (style & 0x1f) > 2)
                || (cls == "Edit" && style & (WS_VSCROLL | WS_HSCROLL).0 != 0)
            {
                return false;
            }
            let first_grand = unsafe { GetWindow(child, GW_CHILD) }.unwrap_or_default();
            if !first_grand.is_invalid() {
                stack.push((child, depth + 1));
            }
            child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
        }
    }
    nodes > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Push { default_btn: bool },
    CheckBox,
    RadioButton,
    GroupBox,
}

pub(crate) fn classify_button(style: u32) -> ButtonKind {
    let ty = style & BS_TYPEMASK as u32;
    if ty == BS_GROUPBOX as u32 {
        ButtonKind::GroupBox
    } else if ty == BS_CHECKBOX as u32
        || ty == BS_AUTOCHECKBOX as u32
        || ty == BS_3STATE as u32
        || ty == BS_AUTO3STATE as u32
    {
        ButtonKind::CheckBox
    } else if ty == BS_RADIOBUTTON as u32 || ty == BS_AUTORADIOBUTTON as u32 {
        ButtonKind::RadioButton
    } else {
        ButtonKind::Push {
            default_btn: ty == BS_DEFPUSHBUTTON as u32,
        }
    }
}

pub(crate) fn style_u32(h: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(h, GWL_STYLE) as u32 }
}

pub(crate) fn has_tabstop(style: u32) -> bool {
    style & WS_TABSTOP.0 != 0
}

pub(crate) fn is_password_edit(style: u32) -> bool {
    style & ES_PASSWORD as u32 != 0
}

pub(crate) fn is_readonly_edit(style: u32) -> bool {
    style & ES_READONLY as u32 != 0
}

pub(crate) fn control_id_string(h: HWND) -> String {
    let id = unsafe { GetDlgCtrlID(h) };
    if id > 0 {
        id.to_string()
    } else {
        String::new()
    }
}

pub(crate) fn focused_hwnd(window: HWND) -> Option<HWND> {
    let tid = unsafe { GetWindowThreadProcessId(window, None) };
    if tid == 0 {
        return None;
    }
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(tid, &mut info) }.is_ok() {
        Some(info.hwndFocus)
    } else {
        None
    }
}

pub(crate) fn send_msg(h: HWND, msg: u32, w: usize, l: isize) -> Option<usize> {
    let mut out = 0usize;
    let res = unsafe {
        SendMessageTimeoutW(
            h,
            msg,
            WPARAM(w),
            LPARAM(l),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            MSG_TIMEOUT_MS,
            Some(&mut out),
        )
    };
    if res.0 == 0 { None } else { Some(out) }
}

/// Reads control text via `SendMessageTimeoutW(WM_GETTEXT)`.
/// Returns `None` on timeout/failure (unknown), never empty string.
pub(crate) fn window_text(h: HWND) -> Option<String> {
    let len = send_msg(h, WM_GETTEXTLENGTH, 0, 0)?;
    let cap = len.checked_add(2).filter(|n| *n <= 65536)?;
    let mut buf = vec![0u16; cap];
    let copied = send_msg(h, WM_GETTEXT, cap, buf.as_mut_ptr() as isize)?;
    if copied != len {
        return None;
    }
    let n = copied;
    Some(String::from_utf16_lossy(&buf[..n]))
}

pub(crate) fn button_check_state(h: HWND) -> Option<usize> {
    send_msg(h, BM_GETCHECK, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_rejects_complex_and_unknown_window_classes() {
        assert!(is_eligible_root_class("Static"));
        assert!(is_eligible_root_class("#32770"));
        assert!(!is_eligible_root_class("Chrome_WidgetWin_1"));
        assert!(!is_eligible_root_class("HwndWrapper[DefaultDomain]"));
        assert!(!is_eligible_root_class("CabinetWClass"));
        assert!(!is_eligible_root_class("XLMAIN"));
        assert!(!is_eligible_root_class("rctrl_renwnd32"));
    }

    #[test]
    fn standard_child_classes_reject_custom_providers() {
        for cls in ["Button", "Edit", "Static", "ListBox", "ComboBox"] {
            assert!(is_standard_child_class(cls));
        }
        for cls in [
            "DirectUIHWND",
            "SysListView32",
            "SysTreeView32",
            "RichEdit20W",
            "CustomWidget",
        ] {
            assert!(!is_standard_child_class(cls));
        }
    }

    #[test]
    fn invalid_hwnd_text_read_is_unknown_not_empty() {
        assert_eq!(window_text(HWND(0xDEAD as *mut _)), None);
        assert_eq!(button_check_state(HWND(0xDEAD as *mut _)), None);
    }

    #[test]
    fn button_style_classification() {
        assert_eq!(classify_button(BS_GROUPBOX as u32), ButtonKind::GroupBox);
        assert_eq!(
            classify_button(BS_AUTOCHECKBOX as u32),
            ButtonKind::CheckBox
        );
        assert_eq!(classify_button(BS_CHECKBOX as u32), ButtonKind::CheckBox);
        assert_eq!(
            classify_button(BS_AUTORADIOBUTTON as u32),
            ButtonKind::RadioButton
        );
        assert_eq!(
            classify_button(BS_DEFPUSHBUTTON as u32),
            ButtonKind::Push { default_btn: true }
        );
        assert_eq!(classify_button(0), ButtonKind::Push { default_btn: false });
    }
}

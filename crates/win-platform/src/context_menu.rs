#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuItem {
    Command {
        id: u32,
        label: String,
        shortcut: Option<String>,
        enabled: bool,
    },
    Separator,
}

/// Formats a Win32 menu item label with optional right-aligned shortcut tab (`"Split clip here\tS"`),
/// escaping literal `&` characters so they never render as unintended mnemonics.
#[must_use]
pub fn format_menu_label(label: &str, shortcut: Option<&str>) -> String {
    let escaped_label = label.replace('&', "&&");
    match shortcut.filter(|s| !s.is_empty()) {
        Some(key) => {
            let escaped_key = key.replace('&', "&&");
            format!("{escaped_label}\t{escaped_key}")
        }
        None => escaped_label,
    }
}

/// Normalizes a menu item list by stripping leading/trailing separators and collapsing consecutive
/// separators so menus built dynamically from context flags never display ugly double dividers.
///
/// Commands with `id == 0` are also dropped because Win32 `TrackPopupMenuEx(..., TPM_RETURNCMD, ...)`
/// reserves `0` for menu dismissal/failure.
#[must_use]
pub fn normalize_menu_items(items: &[ContextMenuItem]) -> Vec<ContextMenuItem> {
    let mut normalized = Vec::with_capacity(items.len());
    let mut pending_separator = false;

    for item in items {
        match item {
            ContextMenuItem::Command { id: 0, .. } => {}
            ContextMenuItem::Command { .. } => {
                if pending_separator && !normalized.is_empty() {
                    normalized.push(ContextMenuItem::Separator);
                }
                pending_separator = false;
                normalized.push(item.clone());
            }
            ContextMenuItem::Separator => {
                if !normalized.is_empty() {
                    pending_separator = true;
                }
            }
        }
    }

    normalized
}

/// Displays a native Windows 11 popup context menu at the current mouse cursor screen
/// coordinates using `TrackPopupMenuEx(..., TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN, ...)`,
/// returning the selected command `id` (or `None` if dismissed or `items` has no commands).
///
/// Always floats above child HWNDs (`ChildVideoHost`) without clipping.
#[must_use]
pub fn show_context_menu_at_cursor(
    parent_hwnd_raw: isize,
    items: &[ContextMenuItem],
) -> Option<u32> {
    if parent_hwnd_raw == 0 {
        return None;
    }

    let normalized = normalize_menu_items(items);
    if normalized.is_empty() {
        return None;
    }

    #[cfg(windows)]
    {
        win_impl::show_normalized_menu_at_cursor(parent_hwnd_raw, &normalized)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
pub use win_impl::set_menu_theme;

#[cfg(not(windows))]
pub fn set_menu_theme(_: bool) {}

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HMENU, IsWindow, MENU_ITEM_FLAGS,
        MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, SetForegroundWindow, TPM_LEFTALIGN,
        TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL,
    };
    use windows::core::{PCSTR, PCWSTR, w};

    use super::{ContextMenuItem, format_menu_label};

    const UXTHEME_ORDINAL_SET_PREFERRED_APP_MODE: usize = 135;
    const UXTHEME_ORDINAL_FLUSH_MENU_THEMES: usize = 136;
    pub(super) const PREFERRED_APP_MODE_FORCE_DARK: i32 = 2;
    pub(super) const PREFERRED_APP_MODE_FORCE_LIGHT: i32 = 3;

    type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemesFn = unsafe extern "system" fn();

    fn encode_wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    /// An unnamed `uxtheme.dll` export, or `None` on Windows versions without it.
    fn uxtheme_export(ordinal: usize) -> Option<unsafe extern "system" fn() -> isize> {
        // SAFETY: Probes already-loaded `uxtheme.dll` first, falling back to System32-only
        // `LoadLibraryExW` to avoid DLL search-order hijacking; intentionally kept loaded for
        // process lifetime so uxtheme retains the preferred app mode state.
        let uxtheme = unsafe {
            GetModuleHandleW(w!("uxtheme.dll"))
                .or_else(|_| LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32))
        }
        .ok()?;
        // SAFETY: `uxtheme` is a valid module handle and the name pointer encodes `ordinal`
        // (`MAKEINTRESOURCEA`).
        unsafe {
            GetProcAddress(
                uxtheme,
                PCSTR::from_raw(std::ptr::without_provenance(ordinal)),
            )
        }
    }

    /// Sets the process's preferred app mode and returns the previous one.
    pub(super) fn swap_preferred_app_mode(mode: i32) -> Option<i32> {
        let raw_fn = uxtheme_export(UXTHEME_ORDINAL_SET_PREFERRED_APP_MODE)?;
        // SAFETY: On Windows 10 1903+ / Windows 11, uxtheme ordinal 135 is
        // `SetPreferredAppMode(PreferredAppMode) -> PreferredAppMode` (`extern "system"`).
        let set_preferred_app_mode = unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, SetPreferredAppModeFn>(
                raw_fn,
            )
        };
        // SAFETY: Callers pass `ForceDark` (`2`) or `ForceLight` (`3`), both defined
        // `PreferredAppMode` values.
        Some(unsafe { set_preferred_app_mode(mode) })
    }

    /// Draws Win32 popup menus dark or light from now on, whatever Windows itself is set to, via
    /// `uxtheme.dll` ordinals 135 (`SetPreferredAppMode`) and 136 (`FlushMenuThemes`).
    /// Degrades silently on older Windows versions where these exports are absent.
    pub fn set_menu_theme(dark: bool) {
        swap_preferred_app_mode(if dark {
            PREFERRED_APP_MODE_FORCE_DARK
        } else {
            PREFERRED_APP_MODE_FORCE_LIGHT
        });
        if let Some(raw_fn) = uxtheme_export(UXTHEME_ORDINAL_FLUSH_MENU_THEMES) {
            // SAFETY: On Windows 10 1809+ / Windows 11, uxtheme ordinal 136 is
            // `FlushMenuThemes()` (`extern "system"`).
            let flush_menu_themes = unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemesFn>(
                    raw_fn,
                )
            };
            // SAFETY: Drops the menu theme cached for the previous mode. It takes no arguments.
            unsafe {
                flush_menu_themes();
            }
        }
    }

    pub(super) struct PopupMenuGuard(HMENU);

    impl PopupMenuGuard {
        pub(super) fn from_normalized_items(items: &[ContextMenuItem]) -> Option<Self> {
            // SAFETY: Creates a fresh Win32 popup `HMENU` owned by this RAII guard.
            let hmenu = unsafe { CreatePopupMenu() }.ok()?;
            if hmenu.is_invalid() {
                return None;
            }
            let guard = Self(hmenu);

            for item in items {
                let appended = match item {
                    ContextMenuItem::Separator => {
                        // SAFETY: `guard.0` is a live `HMENU`; `MF_SEPARATOR` ignores ID and text.
                        unsafe { AppendMenuW(guard.0, MF_SEPARATOR, 0, PCWSTR::null()) }
                    }
                    ContextMenuItem::Command {
                        id,
                        label,
                        shortcut,
                        enabled,
                    } => {
                        debug_assert_ne!(*id, 0, "normalized menu items must exclude id == 0");
                        let formatted = format_menu_label(label, shortcut.as_deref());
                        let wide = encode_wide_nul(&formatted);
                        let flags = MF_STRING
                            | if *enabled {
                                MENU_ITEM_FLAGS(0)
                            } else {
                                MF_GRAYED
                            };
                        // SAFETY: `guard.0` is a live `HMENU` and `wide` is a NUL-terminated UTF-16
                        // buffer alive for the entire `AppendMenuW` call.
                        unsafe { AppendMenuW(guard.0, flags, *id as usize, PCWSTR(wide.as_ptr())) }
                    }
                };
                if appended.is_err() {
                    return None;
                }
            }

            Some(guard)
        }

        pub(super) fn handle(&self) -> HMENU {
            self.0
        }
    }

    impl Drop for PopupMenuGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Destroys the owned popup `HMENU` exactly once on drop.
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
                self.0 = HMENU::default();
            }
        }
    }

    pub(super) fn show_normalized_menu_at_cursor(
        parent_hwnd_raw: isize,
        normalized: &[ContextMenuItem],
    ) -> Option<u32> {
        let parent = HWND(parent_hwnd_raw as *mut _);
        // SAFETY: `IsWindow` safely validates whether `parent` refers to a live Win32 window.
        if !unsafe { IsWindow(Some(parent)).as_bool() } {
            return None;
        }

        let menu = PopupMenuGuard::from_normalized_items(normalized)?;

        let mut pt = POINT::default();
        // SAFETY: `pt` is a valid mutable `POINT` receiving physical screen cursor coordinates.
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return None;
        }

        // SAFETY: Releasing any lingering mouse capture before `TrackPopupMenuEx` prevents the
        // native menu modal loop from fighting an active capture on the parent window.
        let _ = unsafe { ReleaseCapture() };

        // SAFETY: Bringing the owning HWND to the foreground before `TrackPopupMenuEx` ensures
        // clicking outside the popup menu dismisses it cleanly per Microsoft Learn documentation.
        let _ = unsafe { SetForegroundWindow(parent) };

        let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_NONOTIFY).0;
        // SAFETY: `menu.handle()` and `parent` are valid handles; `TPM_RETURNCMD` returns the
        // chosen command ID in `BOOL.0` (or `0` on dismissal/error) without posting `WM_COMMAND`.
        let selected = unsafe { TrackPopupMenuEx(menu.handle(), flags, pt.x, pt.y, parent, None) };

        // SAFETY: Posting benign `WM_NULL` after `TrackPopupMenuEx` forces a message-loop turn so
        // menu dismissal never leaves the parent window stuck (Microsoft Learn KB135788).
        let _ = unsafe { PostMessageW(Some(parent), WM_NULL, WPARAM(0), LPARAM(0)) };

        let cmd_id = selected.0 as u32;
        (cmd_id != 0).then_some(cmd_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(id: u32, label: &str, shortcut: Option<&str>, enabled: bool) -> ContextMenuItem {
        ContextMenuItem::Command {
            id,
            label: label.to_owned(),
            shortcut: shortcut.map(str::to_owned),
            enabled,
        }
    }

    #[test]
    fn format_menu_label_plain_shortcut_and_ampersand_escaping() {
        assert_eq!(format_menu_label("Delete clip", None), "Delete clip");
        assert_eq!(
            format_menu_label("Split clip here", Some("S")),
            "Split clip here\tS"
        );
        assert_eq!(format_menu_label("Cut & keep", None), "Cut && keep");
        assert_eq!(
            format_menu_label("Save & export", Some("Ctrl+E")),
            "Save && export\tCtrl+E"
        );
        assert_eq!(
            format_menu_label("A & B & C", Some("Ctrl+&")),
            "A && B && C\tCtrl+&&"
        );
        assert_eq!(format_menu_label("Play", Some("")), "Play");
    }

    #[test]
    fn normalize_menu_items_strips_collapses_drops_zero_and_preserves_order() {
        assert!(normalize_menu_items(&[]).is_empty());
        assert!(
            normalize_menu_items(&[ContextMenuItem::Separator, ContextMenuItem::Separator])
                .is_empty()
        );
        assert!(
            normalize_menu_items(&[
                ContextMenuItem::Separator,
                cmd(0, "Invalid zero", None, true),
                ContextMenuItem::Separator,
            ])
            .is_empty()
        );

        let input = vec![
            ContextMenuItem::Separator,
            ContextMenuItem::Separator,
            cmd(0, "Leading zero", None, true),
            ContextMenuItem::Separator,
            cmd(1, "Split clip here", Some("S"), true),
            ContextMenuItem::Separator,
            ContextMenuItem::Separator,
            cmd(0, "Middle zero", None, true),
            ContextMenuItem::Separator,
            cmd(2, "Keep only this clip", None, false),
            cmd(3, "Delete clip", Some("Del"), true),
            ContextMenuItem::Separator,
            cmd(0, "Trailing zero", None, true),
            ContextMenuItem::Separator,
        ];

        let expected = vec![
            cmd(1, "Split clip here", Some("S"), true),
            ContextMenuItem::Separator,
            cmd(2, "Keep only this clip", None, false),
            cmd(3, "Delete clip", Some("Del"), true),
        ];

        assert_eq!(normalize_menu_items(&input), expected);
    }

    #[test]
    fn show_context_menu_at_cursor_returns_none_for_null_hwnd_or_empty_items() {
        assert_eq!(show_context_menu_at_cursor(0, &[]), None);
        assert_eq!(
            show_context_menu_at_cursor(0, &[cmd(1, "Split", Some("S"), true)]),
            None
        );
        assert_eq!(show_context_menu_at_cursor(1, &[]), None);
        assert_eq!(
            show_context_menu_at_cursor(
                1,
                &[
                    ContextMenuItem::Separator,
                    cmd(0, "Invalid", None, true),
                    ContextMenuItem::Separator,
                ],
            ),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn win32_popup_menu_builds_expected_items_flags_ids_and_labels() {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMenuItemCount, GetMenuItemID, GetMenuState, GetMenuStringW, MF_BYPOSITION,
            MF_GRAYED, MF_SEPARATOR,
        };

        let items = normalize_menu_items(&[
            ContextMenuItem::Separator,
            cmd(101, "Split & keep", Some("S"), true),
            ContextMenuItem::Separator,
            ContextMenuItem::Separator,
            cmd(202, "Delete clip", Some("Del"), false),
            ContextMenuItem::Separator,
        ]);

        let menu = win_impl::PopupMenuGuard::from_normalized_items(&items)
            .expect("CreatePopupMenu and AppendMenuW should succeed");

        // SAFETY: `menu.handle()` is a live `HMENU` owned by `menu` for the duration of this test.
        unsafe {
            assert_eq!(GetMenuItemCount(Some(menu.handle())), 3);
            assert_eq!(GetMenuItemID(menu.handle(), 0), 101);
            assert_eq!(GetMenuItemID(menu.handle(), 2), 202);

            let mut buf = [0u16; 64];
            let len0 = GetMenuStringW(menu.handle(), 0, Some(&mut buf), MF_BYPOSITION);
            assert!(len0 > 0);
            assert_eq!(
                String::from_utf16_lossy(&buf[..len0 as usize]),
                "Split && keep\tS"
            );
            let state0 = GetMenuState(menu.handle(), 0, MF_BYPOSITION);
            assert_eq!(state0 & MF_GRAYED.0, 0);
            assert_eq!(state0 & MF_SEPARATOR.0, 0);

            let state1 = GetMenuState(menu.handle(), 1, MF_BYPOSITION);
            assert_ne!(state1 & MF_SEPARATOR.0, 0);

            let len2 = GetMenuStringW(menu.handle(), 2, Some(&mut buf), MF_BYPOSITION);
            assert!(len2 > 0);
            assert_eq!(
                String::from_utf16_lossy(&buf[..len2 as usize]),
                "Delete clip\tDel"
            );
            let state2 = GetMenuState(menu.handle(), 2, MF_BYPOSITION);
            assert_ne!(state2 & MF_GRAYED.0, 0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn menus_can_change_between_dark_and_light() {
        use win_impl::{
            PREFERRED_APP_MODE_FORCE_DARK as DARK, PREFERRED_APP_MODE_FORCE_LIGHT as LIGHT,
            swap_preferred_app_mode,
        };

        set_menu_theme(true);
        let Some(mode) = swap_preferred_app_mode(DARK) else {
            return; // This Windows version has no app mode to set.
        };
        assert_eq!(mode, DARK);
        set_menu_theme(false);
        assert_eq!(swap_preferred_app_mode(LIGHT), Some(LIGHT));
        set_menu_theme(true);
        assert_eq!(swap_preferred_app_mode(DARK), Some(DARK));
    }
}

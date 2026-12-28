//! Global Windows low-level keyboard hook (`WH_KEYBOARD_LL`) for intercepting configurable hotkeys,
//! including `Fn+*` chords (`Fn+P`, `Fn+.`, `Fn+,`, `Fn+/`, `Fn+Left/Right`), `Win+*` combos,
//! and dedicated hardware media keys.

use crate::config::{
    HotkeyConfig, KeyBinding, DEFAULT_FN_VK, MOD_FLAG_ALT, MOD_FLAG_CTRL, MOD_FLAG_FN,
    MOD_FLAG_SHIFT, MOD_FLAG_WIN,
};

/// Custom window message ID sent from the keyboard hook to the overlay window.
pub const WM_APP_HOTKEY: u32 = 0x8000 + 1;

/// Actions triggered by global hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum HotkeyAction {
    PlayPause = 1,
    NextTrack = 2,
    PreviousTrack = 3,
    VolumeUp = 4,
    VolumeDown = 5,
    Search = 6,
    ToggleOverlay = 7,
}

impl HotkeyAction {
    /// Converts a `WPARAM` integer back into a `HotkeyAction`.
    #[must_use]
    pub const fn from_usize(val: usize) -> Option<Self> {
        match val {
            1 => Some(Self::PlayPause),
            2 => Some(Self::NextTrack),
            3 => Some(Self::PreviousTrack),
            4 => Some(Self::VolumeUp),
            5 => Some(Self::VolumeDown),
            6 => Some(Self::Search),
            7 => Some(Self::ToggleOverlay),
            _ => None,
        }
    }
}

/// Compiled lookup table of active hotkey bindings.
#[derive(Debug, Clone)]
pub struct HotkeyTable {
    entries: Vec<(KeyBinding, HotkeyAction)>,
    fn_key_vk: u32,
}

impl Default for HotkeyTable {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            fn_key_vk: DEFAULT_FN_VK,
        }
    }
}

impl HotkeyTable {
    /// Builds a `HotkeyTable` from `HotkeyConfig`. Invalid entries are safely skipped.
    #[must_use]
    pub fn from_config(cfg: &HotkeyConfig) -> Self {
        let pairs = [
            (&cfg.play_pause, HotkeyAction::PlayPause),
            (&cfg.next_track, HotkeyAction::NextTrack),
            (&cfg.previous_track, HotkeyAction::PreviousTrack),
            (&cfg.volume_up, HotkeyAction::VolumeUp),
            (&cfg.volume_down, HotkeyAction::VolumeDown),
            (&cfg.search, HotkeyAction::Search),
            (&cfg.toggle_overlay, HotkeyAction::ToggleOverlay),
        ];

        let mut entries = Vec::with_capacity(pairs.len());
        for (spec, action) in pairs {
            if let Some(binding) = KeyBinding::parse(spec) {
                entries.push((binding, action));
            }
        }
        Self {
            entries,
            fn_key_vk: cfg.fn_key_vk,
        }
    }

    /// Returns the configured virtual key code treated as the `Fn` modifier.
    #[must_use]
    pub const fn fn_key_vk(&self) -> u32 {
        self.fn_key_vk
    }

    /// Matches a pressed modifier bitmask and Win32 virtual key against the table.
    #[must_use]
    pub fn match_binding(&self, modifiers: u8, vk: u32) -> Option<HotkeyAction> {
        self.entries
            .iter()
            .find(|(binding, _)| binding.modifiers == modifiers && binding.vk == vk)
            .map(|(_, action)| *action)
    }

    /// Returns the number of successfully parsed bindings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no bindings are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(windows)]
mod platform {
    use super::{
        HotkeyTable, MOD_FLAG_ALT, MOD_FLAG_CTRL, MOD_FLAG_FN, MOD_FLAG_SHIFT, MOD_FLAG_WIN,
        WM_APP_HOTKEY,
    };
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
        KBDLLHOOKSTRUCT, LLKHF_EXTENDED, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP,
    };

    /// Standard extended scan code emitted by keyboards that report `Fn` to Windows.
    const FN_EXTENDED_SCANCODE: u32 = 0x63;

    /// Tag placed in `dwExtraInfo` on synthetic events emitted by `music-control` itself,
    /// so we never re-intercept our own `SendInput` calls while still allowing software remappers.
    const SELF_INJECTED_TAG: usize = 0x4D55_5343;

    static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
    static HOTKEY_TABLE: OnceLock<HotkeyTable> = OnceLock::new();
    static FN_HELD: AtomicBool = AtomicBool::new(false);
    static SWALLOWED_VK: AtomicU32 = AtomicU32::new(0);

    /// RAII guard for the installed Windows low-level keyboard hook.
    pub struct HotkeyHookGuard {
        hook: HHOOK,
    }

    impl HotkeyHookGuard {
        /// Re-installs the `WH_KEYBOARD_LL` hook at the very top of Windows's LIFO hook chain,
        /// then unhooks the previous handle so `music-control` retains first-dibs priority even
        /// if another application installed a keyboard hook later.
        pub fn reassert_topmost(&mut self) {
            // SAFETY: `ll_keyboard_proc` adheres strictly to `LowLevelKeyboardProc`.
            if let Ok(new_hook) =
                unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
            {
                let old_hook = self.hook;
                self.hook = new_hook;
                if !old_hook.0.is_null() {
                    // SAFETY: `old_hook` is a valid previous handle now superseded by `new_hook`.
                    let _ = unsafe { UnhookWindowsHookEx(old_hook) };
                }
            }
        }
    }

    impl Drop for HotkeyHookGuard {
        fn drop(&mut self) {
            if !self.hook.0.is_null() {
                // SAFETY: `self.hook` was created by `SetWindowsHookExW` and is unhooked once.
                let _ = unsafe { UnhookWindowsHookEx(self.hook) };
            }
            TARGET_HWND.store(0, Ordering::Release);
        }
    }

    /// Installs the global `WH_KEYBOARD_LL` hook that posts `WM_APP_HOTKEY` to `target_hwnd`.
    ///
    /// # Errors
    /// Returns a Win32 error string if `SetWindowsHookExW` fails.
    pub fn install_hotkey_hook(
        target_hwnd: HWND,
        table: HotkeyTable,
    ) -> Result<HotkeyHookGuard, String> {
        let _ = HOTKEY_TABLE.set(table);
        TARGET_HWND.store(target_hwnd.0 as isize, Ordering::Release);

        // SAFETY: `ll_keyboard_proc` adheres strictly to the Win32 `LowLevelKeyboardProc` signature.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
            .map_err(|e| format!("failed to install WH_KEYBOARD_LL hook: {e}"))?;

        Ok(HotkeyHookGuard { hook })
    }

    fn current_modifiers() -> u8 {
        let is_down = |vk: VIRTUAL_KEY| -> bool {
            // SAFETY: `GetAsyncKeyState` is safe to call with any valid `VIRTUAL_KEY`.
            (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0
        };

        let mut mods = 0u8;
        if is_down(VK_LWIN) || is_down(VK_RWIN) {
            mods |= MOD_FLAG_WIN;
        }
        if is_down(VK_CONTROL) {
            mods |= MOD_FLAG_CTRL;
        }
        if is_down(VK_MENU) {
            mods |= MOD_FLAG_ALT;
        }
        if is_down(VK_SHIFT) {
            mods |= MOD_FLAG_SHIFT;
        }
        if FN_HELD.load(Ordering::Acquire) {
            mods |= MOD_FLAG_FN;
        }
        mods
    }

    fn is_fn_key_event(kb: &KBDLLHOOKSTRUCT, configured_fn_vk: u32) -> bool {
        if configured_fn_vk != 0 && kb.vkCode == configured_fn_vk {
            return true;
        }
        let is_extended = (kb.flags.0 & LLKHF_EXTENDED.0) != 0;
        is_extended && kb.scanCode == FN_EXTENDED_SCANCODE
    }

    /// Injects a harmless unassigned virtual key (`0xE8`) to suppress the Windows Start menu
    /// when intercepting a `Win+*` hotkey chord.
    fn suppress_start_menu() {
        let vk = VIRTUAL_KEY(0xE8);
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwExtraInfo: SELF_INJECTED_TAG,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwFlags: KEYEVENTF_KEYUP,
                        dwExtraInfo: SELF_INJECTED_TAG,
                        ..Default::default()
                    },
                },
            },
        ];
        // SAFETY: `inputs` is a valid fixed-size Win32 `INPUT` array.
        unsafe {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    unsafe extern "system" fn ll_keyboard_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            // SAFETY: When `code >= 0`, `lparam` points to a valid `KBDLLHOOKSTRUCT`.
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            let is_self_injected = kb.dwExtraInfo == SELF_INJECTED_TAG;

            if !is_self_injected {
                let configured_fn_vk = HOTKEY_TABLE
                    .get()
                    .map_or(super::DEFAULT_FN_VK, HotkeyTable::fn_key_vk);

                if is_fn_key_event(kb, configured_fn_vk) {
                    if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                        FN_HELD.store(true, Ordering::Release);
                    } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                        FN_HELD.store(false, Ordering::Release);
                    }
                    // Swallow Fn when we own it so downstream apps don't hijack Fn chords.
                    return LRESULT(1);
                }

                // Swallow the matching key-up of any key whose key-down we intercepted,
                // preventing downstream apps from receiving orphan key-up events.
                if (msg == WM_KEYUP || msg == WM_SYSKEYUP)
                    && SWALLOWED_VK
                        .compare_exchange(kb.vkCode, 0, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    return LRESULT(1);
                }

                if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                    let mods = current_modifiers();
                    if let Some(table) = HOTKEY_TABLE.get() {
                        if let Some(action) = table.match_binding(mods, kb.vkCode) {
                            let raw_hwnd = TARGET_HWND.load(Ordering::Acquire);
                            if raw_hwnd != 0 {
                                let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
                                if (mods & MOD_FLAG_WIN) != 0 {
                                    suppress_start_menu();
                                }
                                SWALLOWED_VK.store(kb.vkCode, Ordering::Release);
                                // SAFETY: `PostMessageW` is non-blocking and safe to call with a valid `HWND`.
                                let _ = unsafe {
                                    PostMessageW(
                                        hwnd,
                                        WM_APP_HOTKEY,
                                        WPARAM(action as usize),
                                        LPARAM(0),
                                    )
                                };
                                return LRESULT(1);
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: Passing unhandled events to the next hook in the chain.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(windows)]
pub use platform::{install_hotkey_hook, HotkeyHookGuard};

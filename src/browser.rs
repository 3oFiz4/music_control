//! Browser tab replacement via Windows UI Automation (`IUIAutomation`):
//! locates and closes the currently playing music tab (even if it is a background tab),
//! then appends the newly selected validated track URL.

use crate::config::MusicDomain;

/// Known browser window title suffixes/keywords used to identify browser windows.
const BROWSER_MARKERS: &[&str] = &[
    "vivaldi",
    "google chrome",
    "microsoft edge",
    "mozilla firefox",
    "brave",
    "opera",
    "arc",
    "zen browser",
    "waterfox",
    "librewolf",
    "chromium",
];

/// Returns `true` if a top-level window title looks like a supported web browser.
#[must_use]
pub fn is_browser_window_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    BROWSER_MARKERS.iter().any(|m| lower.contains(m))
        || lower.contains("youtube music")
        || lower.contains("soundcloud")
}

/// Finds the index of the tab where music is currently playing.
///
/// Matches by:
/// 1. Tab title containing both the currently playing track title and the active domain name.
/// 2. Tab title containing the currently playing track title (if length >= 3).
/// 3. Tab title containing the active domain name (`"YouTube Music"` / `"SoundCloud"`).
///
/// Returns `None` if no tab matches, ensuring unrelated tabs are never closed.
#[must_use]
pub fn find_matching_tab_index(
    tab_titles: &[String],
    current_track_title: &str,
    domain: MusicDomain,
) -> Option<usize> {
    let track = current_track_title.trim().to_ascii_lowercase();
    let domain_keywords: &[&str] = match domain {
        MusicDomain::YouTubeMusic => &["youtube music", "music.youtube.com", "youtube"],
        MusicDomain::SoundCloud => &["soundcloud"],
    };

    // Pass 1: exact match on both track title and domain keyword.
    if track.chars().count() >= 3 {
        if let Some(idx) = tab_titles.iter().position(|t| {
            let lower = t.to_ascii_lowercase();
            lower.contains(&track) && domain_keywords.iter().any(|kw| lower.contains(kw))
        }) {
            return Some(idx);
        }

        // Pass 2: match on track title alone (e.g., Vivaldi/Chrome tab title without site suffix).
        if let Some(idx) = tab_titles
            .iter()
            .position(|t| t.to_ascii_lowercase().contains(&track))
        {
            return Some(idx);
        }
    }

    // Pass 3: match on domain keyword (preferring "youtube music" over generic "youtube").
    let strict_keywords: &[&str] = match domain {
        MusicDomain::YouTubeMusic => &["youtube music", "music.youtube.com"],
        MusicDomain::SoundCloud => &["soundcloud"],
    };

    tab_titles.iter().position(|t| {
        let lower = t.to_ascii_lowercase();
        strict_keywords.iter().any(|kw| lower.contains(kw))
    })
}

#[cfg(windows)]
mod platform {
    use super::{find_matching_tab_index, is_browser_window_title};
    use crate::config::MusicDomain;
    use crate::media::ensure_com_initialized;
    use crate::search::{open_validated_url, validate_playback_url, SearchError};
    use std::thread;
    use std::time::Duration;
    use windows::core::VARIANT;
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        IUIAutomationSelectionItemPattern, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_ControlTypePropertyId, UIA_InvokePatternId, UIA_SelectionItemPatternId,
        UIA_TabItemControlTypeId,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetCursorPos, GetWindowTextLengthW, GetWindowTextW, IsIconic, IsWindowVisible,
        SetCursorPos, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    const MAX_TABS_PER_WINDOW: i32 = 100;

    /// Replaces the currently playing music tab (by closing it first) and then opens `new_url`.
    ///
    /// Validates `new_url` BEFORE touching any browser tab so an invalid URL never closes a tab.
    ///
    /// # Errors
    /// Returns `SearchError::InvalidUrl` if `new_url` fails strict validation.
    pub fn replace_playing_music_tab(
        current_track_title: &str,
        domain: MusicDomain,
        new_url: &str,
    ) -> Result<(), SearchError> {
        // Always validate the target URL first before closing anything.
        let safe_url = validate_playback_url(new_url, domain)?;

        ensure_com_initialized();
        if close_playing_music_tab(current_track_title, domain) {
            thread::sleep(Duration::from_millis(120));
        }

        open_validated_url(&safe_url, domain)
    }

    fn close_playing_music_tab(current_track_title: &str, domain: MusicDomain) -> bool {
        let browser_hwnds = collect_browser_windows();
        if browser_hwnds.is_empty() {
            return false;
        }

        // SAFETY: Creating the standard Windows UI Automation COM object.
        let Ok(automation): windows::core::Result<IUIAutomation> =
            (unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) })
        else {
            return false;
        };

        let tab_cond_val = VARIANT::from(UIA_TabItemControlTypeId.0);
        // SAFETY: Valid COM call on `automation`.
        let Ok(tab_condition) = (unsafe {
            automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &tab_cond_val)
        }) else {
            return false;
        };

        for hwnd in browser_hwnds {
            // SAFETY: Valid HWND and COM UIA calls.
            let Ok(root) = (unsafe { automation.ElementFromHandle(hwnd) }) else {
                continue;
            };
            let Ok(tabs) = (unsafe { root.FindAll(TreeScope_Descendants, &tab_condition) }) else {
                continue;
            };
            let count = unsafe { tabs.Length().unwrap_or(0) }.min(MAX_TABS_PER_WINDOW);
            if count <= 0 {
                continue;
            }

            let mut elements: Vec<IUIAutomationElement> = Vec::with_capacity(count as usize);
            let mut names: Vec<String> = Vec::with_capacity(count as usize);

            for i in 0..count {
                if let Ok(elem) = unsafe { tabs.GetElement(i) } {
                    let name = unsafe { elem.CurrentName() }
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    elements.push(elem);
                    names.push(name);
                }
            }

            if let Some(matched_idx) = find_matching_tab_index(&names, current_track_title, domain)
            {
                let target_tab = &elements[matched_idx];

                // Strategy 1: invoke the tab's own Close button silently (Chrome/Edge/Firefox).
                if try_invoke_tab_close_button(&automation, target_tab) {
                    return true;
                }

                // Strategy 2: bring browser to foreground and middle-click the exact tab rect
                // (works reliably in Vivaldi, Chrome, Edge, Brave, Firefox without switching active tab).
                if try_middle_click_tab(hwnd, target_tab) {
                    return true;
                }

                // Strategy 3: fallback to UIA Select + Ctrl+W.
                if try_select_and_close_tab(hwnd, target_tab) {
                    return true;
                }
            }
        }

        false
    }

    fn try_invoke_tab_close_button(
        automation: &IUIAutomation,
        tab_elem: &IUIAutomationElement,
    ) -> bool {
        let btn_cond_val = VARIANT::from(UIA_ButtonControlTypeId.0);
        // SAFETY: Standard UIA property condition & child lookup.
        let Ok(btn_cond) = (unsafe {
            automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &btn_cond_val)
        }) else {
            return false;
        };
        let Ok(buttons) = (unsafe { tab_elem.FindAll(TreeScope_Descendants, &btn_cond) }) else {
            return false;
        };
        let count = unsafe { buttons.Length().unwrap_or(0) }.min(8);

        for i in 0..count {
            let Ok(btn) = (unsafe { buttons.GetElement(i) }) else {
                continue;
            };
            let name = unsafe { btn.CurrentName() }
                .map(|b| b.to_string().to_ascii_lowercase())
                .unwrap_or_default();
            if name.contains("close") {
                if let Ok(invoke_pat) = unsafe {
                    btn.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                } {
                    if unsafe { invoke_pat.Invoke() }.is_ok() {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn bring_browser_to_foreground(hwnd: HWND) {
        // SAFETY: Restoring (if minimized) and focusing the target browser window.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        thread::sleep(Duration::from_millis(60));
    }

    fn try_middle_click_tab(hwnd: HWND, tab_elem: &IUIAutomationElement) -> bool {
        let is_offscreen = unsafe { tab_elem.CurrentIsOffscreen() }
            .is_ok_and(windows::Win32::Foundation::BOOL::as_bool);
        if is_offscreen {
            return false;
        }
        let Ok(rect) = (unsafe { tab_elem.CurrentBoundingRectangle() }) else {
            return false;
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return false;
        }

        bring_browser_to_foreground(hwnd);

        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        let mut prev_pos = POINT::default();
        // SAFETY: Save cursor position, middle-click the tab center, and restore cursor position.
        unsafe {
            let had_pos = GetCursorPos(&mut prev_pos).is_ok();
            let _ = SetCursorPos(cx, cy);
            thread::sleep(Duration::from_millis(20));

            let inputs = [
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: MOUSEEVENTF_MIDDLEDOWN,
                            ..Default::default()
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: MOUSEEVENTF_MIDDLEUP,
                            ..Default::default()
                        },
                    },
                },
            ];
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            thread::sleep(Duration::from_millis(20));

            if had_pos {
                let _ = SetCursorPos(prev_pos.x, prev_pos.y);
            }
        }
        true
    }

    fn try_select_and_close_tab(hwnd: HWND, tab_elem: &IUIAutomationElement) -> bool {
        bring_browser_to_foreground(hwnd);
        // SAFETY: Standard UIA SelectionItemPattern + foreground Ctrl+W.
        let Ok(sel_pat) = (unsafe {
            tab_elem.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                UIA_SelectionItemPatternId,
            )
        }) else {
            return false;
        };
        if unsafe { sel_pat.Select() }.is_err() {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
        send_ctrl_w();
        true
    }

    fn send_ctrl_w() {
        let vk_w = VIRTUAL_KEY(u16::from(b'W'));
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk_w,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk_w,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_CONTROL,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
        ];
        // SAFETY: Valid fixed-size Win32 `INPUT` array.
        unsafe {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn collect_browser_windows() -> Vec<HWND> {
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to the stack-local `Vec<HWND>` during `EnumWindows`.
            unsafe {
                if !IsWindowVisible(hwnd).as_bool() {
                    return BOOL(1);
                }
                let len = GetWindowTextLengthW(hwnd);
                if len <= 0 || len > 512 {
                    return BOOL(1);
                }
                let mut buf = vec![0u16; (len + 1) as usize];
                let copied = GetWindowTextW(hwnd, &mut buf);
                if copied > 0 {
                    let title = String::from_utf16_lossy(&buf[..copied as usize]);
                    if is_browser_window_title(&title) {
                        let vec = &mut *(lparam.0 as *mut Vec<HWND>);
                        if vec.len() < 16 {
                            vec.push(hwnd);
                        }
                    }
                }
            }
            BOOL(1)
        }

        let mut hwnds: Vec<HWND> = Vec::with_capacity(8);
        // SAFETY: Synchronous callback over top-level windows.
        unsafe {
            let ptr = std::ptr::addr_of_mut!(hwnds) as isize;
            let _ = EnumWindows(Some(enum_cb), LPARAM(ptr));
        }
        hwnds
    }
}

#[cfg(windows)]
pub use platform::replace_playing_music_tab;

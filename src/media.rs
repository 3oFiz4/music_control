//! Windows native media control (SMTC), Core Audio volume control, and domain detection.

use crate::config::MusicDomain;

/// Snapshot of the current system media playback and master audio state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSnapshot {
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    pub source_app: String,
    pub domain: MusicDomain,
    pub volume_percent: u8,
    pub is_muted: bool,
}

impl MediaSnapshot {
    /// Formats the title line for the overlay bar (e.g., `"Song Title - Artist"` or `"Nothing playing"`).
    #[must_use]
    pub fn display_title(&self) -> String {
        let title = self.title.trim();
        let artist = self.artist.trim();
        if title.is_empty() && artist.is_empty() {
            return "Nothing playing".to_string();
        }
        if artist.is_empty() || title.to_lowercase().contains(&artist.to_lowercase()) {
            title.to_string()
        } else if title.is_empty() {
            artist.to_string()
        } else {
            format!("{title} - {artist}")
        }
    }
}

/// Infers which music domain (`YouTubeMusic` or `SoundCloud`) is currently playing
/// using SMTC metadata and visible browser window titles.
/// Falls back to `default_domain` when nothing is playing or no domain matches.
#[must_use]
pub fn infer_domain_from_hints(
    source_app: &str,
    title: &str,
    window_titles: &[String],
    default_domain: MusicDomain,
) -> MusicDomain {
    let app_lower = source_app.to_ascii_lowercase();
    if app_lower.contains("soundcloud") {
        return MusicDomain::SoundCloud;
    }
    if app_lower.contains("youtube") || app_lower.contains("ytmusic") {
        return MusicDomain::YouTubeMusic;
    }

    let title_lower = title.trim().to_ascii_lowercase();

    // First pass: look for a window whose title contains the currently playing track title.
    if !title_lower.is_empty() {
        for win_title in window_titles {
            let win_lower = win_title.to_ascii_lowercase();
            if win_lower.contains(&title_lower) {
                if win_lower.contains("soundcloud") {
                    return MusicDomain::SoundCloud;
                }
                if win_lower.contains("youtube music") || win_lower.contains("youtube") {
                    return MusicDomain::YouTubeMusic;
                }
            }
        }
    }

    // Second pass: look for any open tab/window indicating SoundCloud or YouTube Music.
    let mut saw_ytm = false;
    let mut saw_sc = false;
    for win_title in window_titles {
        let win_lower = win_title.to_ascii_lowercase();
        if win_lower.contains("soundcloud") {
            saw_sc = true;
        }
        if win_lower.contains("youtube music") {
            saw_ytm = true;
        }
    }

    match (saw_sc, saw_ytm) {
        (true, false) => MusicDomain::SoundCloud,
        (false, true) => MusicDomain::YouTubeMusic,
        _ => default_domain,
    }
}

#[cfg(windows)]
mod platform {
    use super::{infer_domain_from_hints, MediaSnapshot};
    use crate::config::MusicDomain;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
    };
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
        VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
    };

    /// Ensures COM is initialized on the current thread.
    pub fn ensure_com_initialized() {
        // SAFETY: `CoInitializeEx` is safe to call multiple times per thread;
        // RPC_E_CHANGED_MODE is harmless if already initialized with another apartment model.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    }

    /// Reads the current master volume (0..=100) and mute state via Core Audio.
    pub fn get_master_volume() -> (u8, bool) {
        ensure_com_initialized();
        let Ok(endpoint) = get_volume_endpoint() else {
            return (0, false);
        };
        // SAFETY: `endpoint` is a valid COM `IAudioEndpointVolume` pointer.
        unsafe {
            let scalar = endpoint.GetMasterVolumeLevelScalar().unwrap_or(0.0);
            let muted = endpoint
                .GetMute()
                .is_ok_and(windows::Win32::Foundation::BOOL::as_bool);
            let pct = (scalar.clamp(0.0, 1.0) * 100.0).round() as u8;
            (pct, muted)
        }
    }

    /// Adjusts the master volume by `delta_percent` (positive or negative) and returns `(new_pct, muted)`.
    pub fn adjust_master_volume(delta_percent: i16) -> (u8, bool) {
        ensure_com_initialized();
        let Ok(endpoint) = get_volume_endpoint() else {
            return (0, false);
        };
        // SAFETY: `endpoint` is a valid COM `IAudioEndpointVolume` pointer.
        unsafe {
            let current = endpoint.GetMasterVolumeLevelScalar().unwrap_or(0.0);
            let delta = f32::from(delta_percent) / 100.0;
            let next = (current + delta).clamp(0.0, 1.0);
            let _ = endpoint.SetMasterVolumeLevelScalar(next, std::ptr::null());
            if delta_percent > 0 {
                let _ = endpoint.SetMute(false, std::ptr::null());
            }
            let muted = endpoint
                .GetMute()
                .is_ok_and(windows::Win32::Foundation::BOOL::as_bool);
            let pct = (next * 100.0).round() as u8;
            (pct, muted)
        }
    }

    fn get_volume_endpoint() -> windows::core::Result<IAudioEndpointVolume> {
        // SAFETY: Standard Windows Core Audio COM activation for default playback device.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
        }
    }

    /// Queries Windows SMTC for active media session info and detects its domain.
    #[must_use]
    pub fn poll_media_snapshot(default_domain: MusicDomain) -> MediaSnapshot {
        let (volume_percent, is_muted) = get_master_volume();
        let mut title = String::new();
        let mut artist = String::new();
        let mut is_playing = false;
        let mut source_app = String::new();

        if let Ok(manager_op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
            if let Ok(manager) = manager_op.get() {
                if let Ok(session) = manager.GetCurrentSession() {
                    if let Ok(app_id) = session.SourceAppUserModelId() {
                        source_app = app_id.to_string_lossy();
                    }
                    if let Ok(playback) = session.GetPlaybackInfo() {
                        if let Ok(status) = playback.PlaybackStatus() {
                            is_playing = status
                                == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
                        }
                    }
                    if let Ok(props_op) = session.TryGetMediaPropertiesAsync() {
                        if let Ok(props) = props_op.get() {
                            if let Ok(t) = props.Title() {
                                title = t.to_string_lossy();
                            }
                            if let Ok(a) = props.Artist() {
                                artist = a.to_string_lossy();
                            }
                        }
                    }
                }
            }
        }

        let window_titles = collect_visible_window_titles();
        let domain = infer_domain_from_hints(&source_app, &title, &window_titles, default_domain);

        MediaSnapshot {
            title,
            artist,
            is_playing,
            source_app,
            domain,
            volume_percent,
            is_muted,
        }
    }

    /// Toggles Play/Pause via SMTC, falling back to `VK_MEDIA_PLAY_PAUSE`.
    pub fn toggle_play_pause() {
        let handled = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .and_then(|op| op.get())
            .and_then(|mgr| mgr.GetCurrentSession())
            .and_then(|sess| sess.TryTogglePlayPauseAsync())
            .and_then(|op| op.get())
            .unwrap_or(false);

        if !handled {
            send_media_key(VK_MEDIA_PLAY_PAUSE);
        }
    }

    /// Skips to the next track via SMTC, falling back to `VK_MEDIA_NEXT_TRACK`.
    pub fn next_track() {
        let handled = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .and_then(|op| op.get())
            .and_then(|mgr| mgr.GetCurrentSession())
            .and_then(|sess| sess.TrySkipNextAsync())
            .and_then(|op| op.get())
            .unwrap_or(false);

        if !handled {
            send_media_key(VK_MEDIA_NEXT_TRACK);
        }
    }

    /// Skips to the previous track via SMTC, falling back to `VK_MEDIA_PREV_TRACK`.
    pub fn previous_track() {
        let handled = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .and_then(|op| op.get())
            .and_then(|mgr| mgr.GetCurrentSession())
            .and_then(|sess| sess.TrySkipPreviousAsync())
            .and_then(|op| op.get())
            .unwrap_or(false);

        if !handled {
            send_media_key(VK_MEDIA_PREV_TRACK);
        }
    }

    fn send_media_key(vk: VIRTUAL_KEY) {
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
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
                        ..Default::default()
                    },
                },
            },
        ];
        // SAFETY: `inputs` is a valid fixed-size array of Win32 `INPUT` structs.
        unsafe {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn collect_visible_window_titles() -> Vec<String> {
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to the live `Vec<String>` on the stack during `EnumWindows`.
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
                    let vec = &mut *(lparam.0 as *mut Vec<String>);
                    if vec.len() < 128 {
                        vec.push(title);
                    }
                }
            }
            BOOL(1)
        }

        let mut titles: Vec<String> = Vec::with_capacity(32);

        // SAFETY: `enum_cb` only mutates `titles` synchronously while `EnumWindows` executes.
        unsafe {
            let ptr = std::ptr::addr_of_mut!(titles) as isize;
            let _ = EnumWindows(Some(enum_cb), LPARAM(ptr));
        }
        titles
    }
}

#[cfg(windows)]
pub use platform::{
    adjust_master_volume, ensure_com_initialized, get_master_volume, next_track,
    poll_media_snapshot, previous_track, toggle_play_pause,
};

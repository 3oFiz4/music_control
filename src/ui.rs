//! Native Win32 topmost layered floating overlay window with double-buffered GDI rendering.

#[cfg(windows)]
mod platform {
    use crate::browser::replace_playing_music_tab;
    use crate::config::{Config, ListDirection, MusicDomain, RgbColor};
    use crate::hotkey::{
        install_hotkey_hook, HotkeyAction, HotkeyHookGuard, HotkeyTable, WM_APP_HOTKEY,
    };
    use crate::media::{
        adjust_master_volume, ensure_com_initialized, next_track, poll_media_snapshot,
        previous_track, toggle_play_pause,
    };
    use crate::search::{search_music, SearchTrack};
    use crate::state::{ButtonId, OverlayMode, OverlayState, UiEffect};
    use std::cell::RefCell;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
        InvalidateRect, LineTo, MoveToEx, Polygon, SelectObject, SetBkMode, SetTextColor,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER,
        DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HFONT,
        OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SetFocus, VK_BACK, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW,
        GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos,
        ShowWindow, TranslateMessage, ASFW_ANY, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW,
        LWA_ALPHA, LWA_COLORKEY, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SW_HIDE, SW_SHOW,
        SW_SHOWNOACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const WM_APP_SEARCH_DONE: u32 = 0x8000 + 2;
    const TIMER_POLL_MEDIA: usize = 1;
    const TIMER_AUTO_HIDE: usize = 2;
    const TIMER_REASSERT_HOOK: usize = 3;
    const HOOK_REASSERT_INTERVAL_MS: u32 = 5000;

    struct SearchOutcome {
        generation: u64,
        domain: MusicDomain,
        result: Result<Vec<SearchTrack>, String>,
    }

    struct AppContext {
        config: Config,
        state: OverlayState,
        search_tx: Sender<SearchOutcome>,
        search_rx: Receiver<SearchOutcome>,
        hook_guard: Option<HotkeyHookGuard>,
        font_title: HFONT,
        font_button: HFONT,
        font_search: HFONT,
        font_list: HFONT,
    }

    thread_local! {
        static APP_CTX: RefCell<Option<AppContext>> = const { RefCell::new(None) };
    }

    /// Layout rectangles computed from `Config` and current `OverlayState`.
    struct Layout {
        total_width: i32,
        total_height: i32,
        top_bar: RECT,
        list_area: Option<RECT>,
        buttons: [(ButtonId, RECT); 5],
    }

    fn compute_layout(cfg: &Config, state: &OverlayState) -> Layout {
        let p = &cfg.position;
        let w = p.width;
        let list_rows = state.visible_list_rows() as i32;
        let list_h = if list_rows > 0 {
            list_rows * p.list_item_height + 2
        } else {
            0
        };

        let (list_area, top_bar_y, buttons_y, total_height) = match p.search_list_direction {
            ListDirection::Above if list_h > 0 => {
                let list_rect = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: list_h,
                };
                let bar_y = list_h;
                let btn_y = bar_y + p.title_bar_height + p.row_gap;
                let total_h = btn_y + p.button_height;
                (Some(list_rect), bar_y, btn_y, total_h)
            }
            _ => {
                let bar_y = 0;
                let btn_y = p.title_bar_height + p.row_gap;
                let base_h = btn_y + p.button_height;
                if list_h > 0 {
                    let list_top = p.title_bar_height;
                    let list_rect = RECT {
                        left: 0,
                        top: list_top,
                        right: w,
                        bottom: list_top + list_h,
                    };
                    let total_h = base_h.max(list_top + list_h);
                    (Some(list_rect), bar_y, btn_y, total_h)
                } else {
                    (None, bar_y, btn_y, base_h)
                }
            }
        };

        let top_bar = RECT {
            left: 0,
            top: top_bar_y,
            right: w,
            bottom: top_bar_y + p.title_bar_height,
        };

        let total_gaps = p.button_gap * 4;
        let btn_w = (w - total_gaps) / 5;
        let ids = [
            ButtonId::Volume,
            ButtonId::Previous,
            ButtonId::PlayPause,
            ButtonId::Next,
            ButtonId::Search,
        ];
        let mut buttons = [(ButtonId::Volume, RECT::default()); 5];
        for (i, id) in ids.iter().enumerate() {
            let left = (i as i32) * (btn_w + p.button_gap);
            let right = if i == 4 { w } else { left + btn_w };
            buttons[i] = (
                *id,
                RECT {
                    left,
                    top: buttons_y,
                    right,
                    bottom: buttons_y + p.button_height,
                },
            );
        }

        Layout {
            total_width: w,
            total_height,
            top_bar,
            list_area,
            buttons,
        }
    }

    fn create_ui_font(family: &str, height: i32, weight: i32) -> HFONT {
        let mut face_wide: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
        if face_wide.len() > 32 {
            face_wide.truncate(31);
            face_wide.push(0);
        }
        // SAFETY: `face_wide` is a null-terminated UTF-16 font family name.
        unsafe {
            CreateFontW(
                -height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET.0.into(),
                OUT_DEFAULT_PRECIS.0.into(),
                CLIP_DEFAULT_PRECIS.0.into(),
                CLEARTYPE_QUALITY.0.into(),
                (DEFAULT_PITCH.0 | FF_DONTCARE.0).into(),
                PCWSTR(face_wide.as_ptr()),
            )
        }
    }

    /// Runs the main Win32 floating music control overlay application loop.
    ///
    /// # Errors
    /// Returns an error string if window creation or hotkey registration fails.
    pub fn run_overlay(config: Config) -> Result<(), String> {
        ensure_com_initialized();

        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
            .into();

        let class_name: Vec<u16> = "MusicControlOverlayClass\0".encode_utf16().collect();

        // Single-instance handoff: cleanly close any already-running music-control overlay
        // so multiple instances never compete over the global WH_KEYBOARD_LL hook.
        if let Ok(existing) = unsafe { FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) } {
            if !existing.0.is_null() {
                unsafe {
                    let _ = PostMessageW(existing, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                thread::sleep(std::time::Duration::from_millis(80));
            }
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };

        // SAFETY: `wc` is properly initialized and `class_name` is null-terminated.
        if unsafe { RegisterClassExW(&wc) } == 0 {
            return Err("RegisterClassExW failed".into());
        }

        let initial_state = OverlayState::new(&config);
        let layout = compute_layout(&config, &initial_state);
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let (x, y) = config.compute_window_origin(
            screen_w,
            screen_h,
            layout.total_width,
            layout.total_height,
        );

        let font_title = create_ui_font(
            &config.font.family,
            config.font.title_size,
            config.font.weight,
        );
        let font_button = create_ui_font(
            &config.font.family,
            config.font.button_size,
            config.font.weight,
        );
        let font_search = create_ui_font(
            &config.font.family,
            config.font.search_size,
            config.font.weight,
        );
        let font_list = create_ui_font(
            &config.font.family,
            config.font.list_size,
            config.font.weight,
        );

        let (search_tx, search_rx) = mpsc::channel();
        let hotkey_table = HotkeyTable::from_config(&config.hotkeys);
        let poll_ms = config.behavior.poll_interval_ms;
        let transparent_key =
            ColorConfig::parse_or(&config.colors.transparent_key, RgbColor::new(1, 1, 1));
        let opacity = config.position.opacity;

        let mut ctx = AppContext {
            state: initial_state,
            config,
            search_tx,
            search_rx,
            hook_guard: None,
            font_title,
            font_button,
            font_search,
            font_list,
        };
        ctx.state.media = poll_media_snapshot(ctx.config.behavior.default_domain);

        APP_CTX.with(|cell| {
            *cell.borrow_mut() = Some(ctx);
        });

        let title_wide: Vec<u16> = "Music Control\0".encode_utf16().collect();
        // SAFETY: Creating a standard Win32 layered topmost popup window.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title_wide.as_ptr()),
                WS_POPUP,
                x,
                y,
                layout.total_width,
                layout.total_height,
                None,
                None,
                hinstance,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        // SAFETY: `hwnd` is valid; configure color-key transparency for gaps + global opacity.
        unsafe {
            let _ = SetLayeredWindowAttributes(
                hwnd,
                COLORREF(transparent_key.to_colorref()),
                opacity,
                LWA_COLORKEY | LWA_ALPHA,
            );
            let _ = SetTimer(hwnd, TIMER_POLL_MEDIA, poll_ms, None);
            let _ = SetTimer(hwnd, TIMER_REASSERT_HOOK, HOOK_REASSERT_INTERVAL_MS, None);
        }

        let hook_guard = install_hotkey_hook(hwnd, hotkey_table)?;
        APP_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow_mut().as_mut() {
                ctx.hook_guard = Some(hook_guard);
            }
        });

        // Show briefly at startup so the user sees the overlay is active.
        show_overlay_hud(hwnd, false);

        let mut msg = MSG::default();
        // SAFETY: Standard Win32 message loop.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Clean up GDI font handles.
        APP_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow_mut().take() {
                unsafe {
                    let _ = DeleteObject(ctx.font_title);
                    let _ = DeleteObject(ctx.font_button);
                    let _ = DeleteObject(ctx.font_search);
                    let _ = DeleteObject(ctx.font_list);
                }
            }
        });

        Ok(())
    }

    use crate::config::ColorConfig;

    fn reposition_window(hwnd: HWND) {
        APP_CTX.with(|cell| {
            let borrow = cell.borrow();
            let Some(ctx) = borrow.as_ref() else {
                return;
            };
            let layout = compute_layout(&ctx.config, &ctx.state);
            let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
            let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
            let (x, y) = ctx.config.compute_window_origin(
                screen_w,
                screen_h,
                layout.total_width,
                layout.total_height,
            );
            // SAFETY: Resizing, moving, and actively re-asserting HWND_TOPMOST on our window.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    layout.total_width,
                    layout.total_height,
                    SWP_NOACTIVATE,
                );
            }
        });
    }

    fn show_overlay_hud(hwnd: HWND, activate: bool) {
        let auto_hide_ms = APP_CTX.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(ctx) = borrow.as_mut() else {
                return 0;
            };
            ctx.state.visible = true;
            if ctx.state.is_search_active() {
                0
            } else {
                ctx.config.behavior.auto_hide_ms
            }
        });

        reposition_window(hwnd);

        // SAFETY: Showing our own window on the UI thread.
        unsafe {
            if activate {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(hwnd);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = InvalidateRect(hwnd, None, false);

            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            if auto_hide_ms > 0 {
                let _ = SetTimer(hwnd, TIMER_AUTO_HIDE, auto_hide_ms, None);
            }
        }
    }

    fn hide_overlay(hwnd: HWND) {
        APP_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow_mut().as_mut() {
                ctx.state.visible = false;
            }
        });
        // SAFETY: Hiding our own window and cancelling the auto-hide timer.
        unsafe {
            let _ = KillTimer(hwnd, TIMER_AUTO_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    fn handle_effect(hwnd: HWND, effect: UiEffect) {
        match effect {
            UiEffect::None => {
                reposition_window(hwnd);
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            UiEffect::HideOverlay => {
                hide_overlay(hwnd);
            }
            UiEffect::PlayTrackAndHide(track) => {
                let current_title = APP_CTX.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|ctx| ctx.state.media.title.clone())
                        .unwrap_or_default()
                });
                // Grant foreground activation permission while our overlay still holds focus
                // so the background thread can bring the browser forward to close the old tab.
                unsafe {
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                }
                hide_overlay(hwnd);
                thread::spawn(move || {
                    let _ = replace_playing_music_tab(&current_title, track.domain, &track.url);
                });
            }
            UiEffect::RunSearch { domain, query } => {
                reposition_window(hwnd);
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }

                let launch_params = APP_CTX.with(|cell| {
                    let borrow = cell.borrow();
                    borrow.as_ref().map(|ctx| {
                        (
                            ctx.state.search_generation,
                            ctx.config.behavior.max_search_results,
                            ctx.config.behavior.search_timeout_ms,
                            ctx.search_tx.clone(),
                        )
                    })
                });

                if let Some((generation, max_results, timeout_ms, tx)) = launch_params {
                    let raw_hwnd = hwnd.0 as isize;
                    thread::spawn(move || {
                        let res = search_music(domain, &query, max_results, timeout_ms)
                            .map_err(|e| e.to_string());
                        let _ = tx.send(SearchOutcome {
                            generation,
                            domain,
                            result: res,
                        });
                        let target = HWND(raw_hwnd as *mut core::ffi::c_void);
                        // SAFETY: `PostMessageW` is thread-safe for notifying the UI thread.
                        unsafe {
                            let _ = PostMessageW(target, WM_APP_SEARCH_DONE, WPARAM(0), LPARAM(0));
                        }
                    });
                }
            }
        }
    }

    fn handle_hotkey(hwnd: HWND, action: HotkeyAction) {
        match action {
            HotkeyAction::PlayPause => {
                toggle_play_pause();
                refresh_media_state();
                show_overlay_hud(hwnd, false);
            }
            HotkeyAction::NextTrack => {
                next_track();
                refresh_media_state();
                show_overlay_hud(hwnd, false);
            }
            HotkeyAction::PreviousTrack => {
                previous_track();
                refresh_media_state();
                show_overlay_hud(hwnd, false);
            }
            HotkeyAction::VolumeUp => {
                let step = APP_CTX.with(|c| {
                    c.borrow()
                        .as_ref()
                        .map_or(5, |ctx| ctx.config.behavior.volume_step)
                });
                let (pct, muted) = adjust_master_volume(i16::from(step));
                APP_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        ctx.state.media.volume_percent = pct;
                        ctx.state.media.is_muted = muted;
                    }
                });
                show_overlay_hud(hwnd, false);
            }
            HotkeyAction::VolumeDown => {
                let step = APP_CTX.with(|c| {
                    c.borrow()
                        .as_ref()
                        .map_or(5, |ctx| ctx.config.behavior.volume_step)
                });
                let (pct, muted) = adjust_master_volume(-i16::from(step));
                APP_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        ctx.state.media.volume_percent = pct;
                        ctx.state.media.is_muted = muted;
                    }
                });
                show_overlay_hud(hwnd, false);
            }
            HotkeyAction::Search => {
                refresh_media_state();
                APP_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        ctx.state.enter_search();
                    }
                });
                show_overlay_hud(hwnd, true);
            }
            HotkeyAction::ToggleOverlay => {
                let is_visible =
                    APP_CTX.with(|c| c.borrow().as_ref().is_some_and(|ctx| ctx.state.visible));
                if is_visible {
                    hide_overlay(hwnd);
                } else {
                    refresh_media_state();
                    show_overlay_hud(hwnd, false);
                }
            }
        }
    }

    fn refresh_media_state() {
        let default_domain = APP_CTX.with(|cell| {
            cell.borrow()
                .as_ref()
                .map_or(MusicDomain::YouTubeMusic, |ctx| {
                    ctx.config.behavior.default_domain
                })
        });
        let snapshot = poll_media_snapshot(default_domain);
        APP_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow_mut().as_mut() {
                ctx.state.media = snapshot;
            }
        });
    }

    fn point_in_rect(x: i32, y: i32, r: &RECT) -> bool {
        x >= r.left && x < r.right && y >= r.top && y < r.bottom
    }

    fn handle_click(hwnd: HWND, x: i32, y: i32) {
        let mut clicked_button: Option<ButtonId> = None;
        let mut clicked_track: Option<SearchTrack> = None;

        APP_CTX.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(ctx) = borrow.as_mut() else {
                return;
            };
            let layout = compute_layout(&ctx.config, &ctx.state);

            if let Some(list_rect) = layout.list_area {
                if point_in_rect(x, y, &list_rect) {
                    if let OverlayMode::SearchResults { results, .. } = &ctx.state.mode {
                        let idx =
                            ((y - list_rect.top) / ctx.config.position.list_item_height) as usize;
                        if let Some(track) = results.get(idx).cloned() {
                            ctx.state.mode = OverlayMode::Normal;
                            ctx.state.search_query.clear();
                            ctx.state.visible = false;
                            clicked_track = Some(track);
                            return;
                        }
                    }
                }
            }

            for (id, rect) in &layout.buttons {
                if point_in_rect(x, y, rect) {
                    clicked_button = Some(*id);
                    break;
                }
            }
        });

        if let Some(track) = clicked_track {
            handle_effect(hwnd, UiEffect::PlayTrackAndHide(track));
            return;
        }

        if let Some(btn) = clicked_button {
            match btn {
                ButtonId::PlayPause => handle_hotkey(hwnd, HotkeyAction::PlayPause),
                ButtonId::Previous => handle_hotkey(hwnd, HotkeyAction::PreviousTrack),
                ButtonId::Next => handle_hotkey(hwnd, HotkeyAction::NextTrack),
                ButtonId::Search => handle_hotkey(hwnd, HotkeyAction::Search),
                ButtonId::Volume => handle_hotkey(hwnd, HotkeyAction::VolumeUp),
            }
        }
    }

    struct Palette {
        bg: RgbColor,
        surface: RgbColor,
        hover: RgbColor,
        sel_bg: RgbColor,
        text: RgbColor,
        muted: RgbColor,
        sel_text: RgbColor,
        icon: RgbColor,
        border: RgbColor,
        key: RgbColor,
    }

    impl Palette {
        fn from_config(cfg: &Config) -> Self {
            Self {
                bg: ColorConfig::parse_or(&cfg.colors.background, RgbColor::new(10, 10, 10)),
                surface: ColorConfig::parse_or(&cfg.colors.surface, RgbColor::new(10, 10, 10)),
                hover: ColorConfig::parse_or(&cfg.colors.surface_hover, RgbColor::new(34, 34, 34)),
                sel_bg: ColorConfig::parse_or(&cfg.colors.selection_bg, RgbColor::new(38, 38, 38)),
                text: ColorConfig::parse_or(&cfg.colors.text_primary, RgbColor::new(255, 255, 255)),
                muted: ColorConfig::parse_or(&cfg.colors.text_muted, RgbColor::new(160, 160, 160)),
                sel_text: ColorConfig::parse_or(
                    &cfg.colors.selection_text,
                    RgbColor::new(255, 255, 255),
                ),
                icon: ColorConfig::parse_or(&cfg.colors.icon, RgbColor::new(255, 255, 255)),
                border: ColorConfig::parse_or(&cfg.colors.border, RgbColor::new(58, 58, 58)),
                key: ColorConfig::parse_or(&cfg.colors.transparent_key, RgbColor::new(1, 1, 1)),
            }
        }
    }

    fn paint_overlay(hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: Standard Win32 `BeginPaint`/`EndPaint` pair with double-buffered offscreen DC.
        unsafe {
            let hdc = BeginPaint(hwnd, &mut ps);
            APP_CTX.with(|cell| {
                let borrow = cell.borrow();
                let Some(ctx) = borrow.as_ref() else {
                    return;
                };
                let layout = compute_layout(&ctx.config, &ctx.state);
                let pal = Palette::from_config(&ctx.config);

                let mem_dc = CreateCompatibleDC(hdc);
                let mem_bmp = CreateCompatibleBitmap(hdc, layout.total_width, layout.total_height);
                let old_bmp = SelectObject(mem_dc, mem_bmp);

                // Fill entire canvas with transparent color key so gaps between boxes are transparent.
                let key_brush = CreateSolidBrush(COLORREF(pal.key.to_colorref()));
                let full_rect = RECT {
                    left: 0,
                    top: 0,
                    right: layout.total_width,
                    bottom: layout.total_height,
                };
                FillRect(mem_dc, &full_rect, key_brush);
                let _ = DeleteObject(key_brush);

                SetBkMode(mem_dc, TRANSPARENT);
                let bg_brush = CreateSolidBrush(COLORREF(pal.bg.to_colorref()));

                paint_top_bar(mem_dc, ctx, &layout, &pal, bg_brush);
                if !ctx.state.is_search_active() || layout.list_area.is_none() {
                    paint_buttons(mem_dc, ctx, &layout, &pal);
                }
                if let Some(list_rect) = layout.list_area {
                    paint_search_list(mem_dc, ctx, &layout, list_rect, &pal, bg_brush);
                }

                let _ = DeleteObject(bg_brush);

                let _ = BitBlt(
                    hdc,
                    0,
                    0,
                    layout.total_width,
                    layout.total_height,
                    mem_dc,
                    0,
                    0,
                    SRCCOPY,
                );

                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(mem_bmp);
                let _ = DeleteDC(mem_dc);
            });
            let _ = EndPaint(hwnd, &ps);
        }
    }

    unsafe fn paint_top_bar(
        mem_dc: windows::Win32::Graphics::Gdi::HDC,
        ctx: &AppContext,
        layout: &Layout,
        pal: &Palette,
        bg_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    ) {
        let state = &ctx.state;
        unsafe {
            FillRect(mem_dc, &layout.top_bar, bg_brush);

            let icon_box_w = 22;
            let domain_icon_rect = RECT {
                left: layout.top_bar.right - icon_box_w,
                top: layout.top_bar.top,
                right: layout.top_bar.right,
                bottom: layout.top_bar.bottom,
            };
            draw_domain_icon(
                mem_dc,
                &domain_icon_rect,
                state.active_domain(),
                &ctx.config,
            );

            if state.is_search_active() {
                let mag_rect = RECT {
                    left: layout.top_bar.left + 2,
                    top: layout.top_bar.top,
                    right: layout.top_bar.left + 20,
                    bottom: layout.top_bar.bottom,
                };
                draw_search_icon(mem_dc, &mag_rect, pal.icon);

                let mut text_rect = RECT {
                    left: layout.top_bar.left + 22,
                    top: layout.top_bar.top,
                    right: layout.top_bar.right - icon_box_w - 4,
                    bottom: layout.top_bar.bottom,
                };
                SelectObject(mem_dc, ctx.font_search);
                let display = if state.search_query.is_empty() {
                    SetTextColor(mem_dc, COLORREF(pal.muted.to_colorref()));
                    format!("Search {}...", state.active_domain().display_name())
                } else {
                    SetTextColor(mem_dc, COLORREF(pal.text.to_colorref()));
                    format!("{}|", state.search_query)
                };
                let mut wide: Vec<u16> = display.encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut text_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            } else {
                let mut text_rect = RECT {
                    left: layout.top_bar.left + 6,
                    top: layout.top_bar.top,
                    right: layout.top_bar.right - icon_box_w - 4,
                    bottom: layout.top_bar.bottom,
                };
                SelectObject(mem_dc, ctx.font_title);
                SetTextColor(mem_dc, COLORREF(pal.text.to_colorref()));
                let mut wide: Vec<u16> = state.media.display_title().encode_utf16().collect();
                DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut text_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
    }

    unsafe fn paint_buttons(
        mem_dc: windows::Win32::Graphics::Gdi::HDC,
        ctx: &AppContext,
        layout: &Layout,
        pal: &Palette,
    ) {
        let state = &ctx.state;
        unsafe {
            let surf_brush = CreateSolidBrush(COLORREF(pal.surface.to_colorref()));
            let hover_brush = CreateSolidBrush(COLORREF(pal.hover.to_colorref()));

            for (id, rect) in &layout.buttons {
                let is_hovered = state.hovered_button == Some(*id);
                FillRect(
                    mem_dc,
                    rect,
                    if is_hovered { hover_brush } else { surf_brush },
                );

                match id {
                    ButtonId::Volume => {
                        SelectObject(mem_dc, ctx.font_button);
                        SetTextColor(mem_dc, COLORREF(pal.text.to_colorref()));
                        let label = if state.media.is_muted {
                            "MUTE".to_string()
                        } else {
                            format!("{}%", state.media.volume_percent)
                        };
                        let mut wide: Vec<u16> = label.encode_utf16().collect();
                        let mut r = *rect;
                        DrawTextW(
                            mem_dc,
                            &mut wide,
                            &mut r,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    }
                    ButtonId::Previous => draw_prev_icon(mem_dc, rect, pal.icon),
                    ButtonId::PlayPause => {
                        if state.media.is_playing {
                            draw_pause_icon(mem_dc, rect, pal.icon);
                        } else {
                            draw_play_icon(mem_dc, rect, pal.icon);
                        }
                    }
                    ButtonId::Next => draw_next_icon(mem_dc, rect, pal.icon),
                    ButtonId::Search => draw_search_icon(mem_dc, rect, pal.icon),
                }
            }

            let _ = DeleteObject(surf_brush);
            let _ = DeleteObject(hover_brush);
        }
    }

    unsafe fn paint_search_list(
        mem_dc: windows::Win32::Graphics::Gdi::HDC,
        ctx: &AppContext,
        layout: &Layout,
        list_rect: RECT,
        pal: &Palette,
        bg_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    ) {
        let state = &ctx.state;
        let row_h = ctx.config.position.list_item_height;
        unsafe {
            FillRect(mem_dc, &list_rect, bg_brush);

            let div_pen = CreatePen(PS_SOLID, 1, COLORREF(pal.border.to_colorref()));
            let old_pen = SelectObject(mem_dc, div_pen);
            let div_y = if list_rect.top >= layout.top_bar.bottom {
                list_rect.top
            } else {
                list_rect.bottom - 1
            };
            let _ = MoveToEx(mem_dc, list_rect.left, div_y, None);
            let _ = LineTo(mem_dc, list_rect.right, div_y);
            SelectObject(mem_dc, old_pen);
            let _ = DeleteObject(div_pen);

            SelectObject(mem_dc, ctx.font_list);
            let sel_brush = CreateSolidBrush(COLORREF(pal.sel_bg.to_colorref()));

            match &state.mode {
                OverlayMode::Searching { domain } => {
                    SetTextColor(mem_dc, COLORREF(pal.muted.to_colorref()));
                    let mut r = RECT {
                        left: list_rect.left + 6,
                        top: list_rect.top + 1,
                        right: list_rect.right - 6,
                        bottom: list_rect.top + row_h,
                    };
                    let mut wide: Vec<u16> = format!("Searching {}...", domain.display_name())
                        .encode_utf16()
                        .collect();
                    DrawTextW(
                        mem_dc,
                        &mut wide,
                        &mut r,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
                OverlayMode::SearchMessage { message, .. } => {
                    SetTextColor(mem_dc, COLORREF(pal.muted.to_colorref()));
                    let mut r = RECT {
                        left: list_rect.left + 6,
                        top: list_rect.top + 1,
                        right: list_rect.right - 6,
                        bottom: list_rect.top + row_h,
                    };
                    let mut wide: Vec<u16> = message.encode_utf16().collect();
                    DrawTextW(
                        mem_dc,
                        &mut wide,
                        &mut r,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
                OverlayMode::SearchResults {
                    results,
                    selected_index,
                    ..
                } => {
                    for (i, track) in results.iter().enumerate() {
                        let row_top = list_rect.top + 1 + (i as i32) * row_h;
                        let row_rect = RECT {
                            left: list_rect.left,
                            top: row_top,
                            right: list_rect.right,
                            bottom: row_top + row_h,
                        };
                        let is_selected =
                            i == *selected_index || state.hovered_list_index == Some(i);
                        if is_selected {
                            FillRect(mem_dc, &row_rect, sel_brush);
                            SetTextColor(mem_dc, COLORREF(pal.sel_text.to_colorref()));
                        } else {
                            SetTextColor(mem_dc, COLORREF(pal.text.to_colorref()));
                        }
                        let mut text_r = RECT {
                            left: row_rect.left + 6,
                            top: row_rect.top,
                            right: row_rect.right - 6,
                            bottom: row_rect.bottom,
                        };
                        let prefix = if i == *selected_index { "> " } else { "  " };
                        let label = format!("{prefix}{}", track.display_label());
                        let mut wide: Vec<u16> = label.encode_utf16().collect();
                        DrawTextW(
                            mem_dc,
                            &mut wide,
                            &mut text_r,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
                _ => {}
            }

            let _ = DeleteObject(sel_brush);
        }
    }

    unsafe fn draw_play_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        color: RgbColor,
    ) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        let pts = [
            POINT {
                x: cx - 3,
                y: cy - 5,
            },
            POINT {
                x: cx - 3,
                y: cy + 5,
            },
            POINT { x: cx + 5, y: cy },
        ];
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color.to_colorref()));
            let pen = CreatePen(PS_SOLID, 1, COLORREF(color.to_colorref()));
            let old_b = SelectObject(hdc, brush);
            let old_p = SelectObject(hdc, pen);
            let _ = Polygon(hdc, &pts);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(brush);
            let _ = DeleteObject(pen);
        }
    }

    unsafe fn draw_pause_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        color: RgbColor,
    ) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color.to_colorref()));
            let left_bar = RECT {
                left: cx - 4,
                top: cy - 5,
                right: cx - 1,
                bottom: cy + 5,
            };
            let right_bar = RECT {
                left: cx + 1,
                top: cy - 5,
                right: cx + 4,
                bottom: cy + 5,
            };
            FillRect(hdc, &left_bar, brush);
            FillRect(hdc, &right_bar, brush);
            let _ = DeleteObject(brush);
        }
    }

    unsafe fn draw_prev_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        color: RgbColor,
    ) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        let pts = [
            POINT {
                x: cx + 5,
                y: cy - 5,
            },
            POINT {
                x: cx + 5,
                y: cy + 5,
            },
            POINT { x: cx - 3, y: cy },
        ];
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color.to_colorref()));
            let pen = CreatePen(PS_SOLID, 1, COLORREF(color.to_colorref()));
            let bar = RECT {
                left: cx - 5,
                top: cy - 5,
                right: cx - 3,
                bottom: cy + 5,
            };
            FillRect(hdc, &bar, brush);
            let old_b = SelectObject(hdc, brush);
            let old_p = SelectObject(hdc, pen);
            let _ = Polygon(hdc, &pts);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(brush);
            let _ = DeleteObject(pen);
        }
    }

    unsafe fn draw_next_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        color: RgbColor,
    ) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        let pts = [
            POINT {
                x: cx - 5,
                y: cy - 5,
            },
            POINT {
                x: cx - 5,
                y: cy + 5,
            },
            POINT { x: cx + 3, y: cy },
        ];
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color.to_colorref()));
            let pen = CreatePen(PS_SOLID, 1, COLORREF(color.to_colorref()));
            let bar = RECT {
                left: cx + 3,
                top: cy - 5,
                right: cx + 5,
                bottom: cy + 5,
            };
            FillRect(hdc, &bar, brush);
            let old_b = SelectObject(hdc, brush);
            let old_p = SelectObject(hdc, pen);
            let _ = Polygon(hdc, &pts);
            SelectObject(hdc, old_b);
            SelectObject(hdc, old_p);
            let _ = DeleteObject(brush);
            let _ = DeleteObject(pen);
        }
    }

    unsafe fn draw_search_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        color: RgbColor,
    ) {
        let cx = (rect.left + rect.right) / 2 - 1;
        let cy = (rect.top + rect.bottom) / 2 - 1;
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, COLORREF(color.to_colorref()));
            let null_brush = windows::Win32::Graphics::Gdi::GetStockObject(
                windows::Win32::Graphics::Gdi::NULL_BRUSH,
            );
            let old_p = SelectObject(hdc, pen);
            let old_b = SelectObject(hdc, null_brush);
            let _ = Ellipse(hdc, cx - 4, cy - 4, cx + 3, cy + 3);
            let _ = MoveToEx(hdc, cx + 2, cy + 2, None);
            let _ = LineTo(hdc, cx + 5, cy + 5);
            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            let _ = DeleteObject(pen);
        }
    }

    unsafe fn draw_domain_icon(
        hdc: windows::Win32::Graphics::Gdi::HDC,
        rect: &RECT,
        domain: MusicDomain,
        cfg: &Config,
    ) {
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        match domain {
            MusicDomain::YouTubeMusic => {
                let accent = ColorConfig::parse_or(
                    &cfg.colors.youtube_music_accent,
                    RgbColor::new(255, 0, 51),
                );
                let white = RgbColor::new(255, 255, 255);
                unsafe {
                    let brush = CreateSolidBrush(COLORREF(accent.to_colorref()));
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(accent.to_colorref()));
                    let old_b = SelectObject(hdc, brush);
                    let old_p = SelectObject(hdc, pen);
                    let _ = Ellipse(hdc, cx - 6, cy - 6, cx + 6, cy + 6);
                    SelectObject(hdc, old_b);
                    SelectObject(hdc, old_p);
                    let _ = DeleteObject(brush);
                    let _ = DeleteObject(pen);

                    let w_brush = CreateSolidBrush(COLORREF(white.to_colorref()));
                    let w_pen = CreatePen(PS_SOLID, 1, COLORREF(white.to_colorref()));
                    let pts = [
                        POINT {
                            x: cx - 2,
                            y: cy - 3,
                        },
                        POINT {
                            x: cx - 2,
                            y: cy + 3,
                        },
                        POINT { x: cx + 3, y: cy },
                    ];
                    let ob = SelectObject(hdc, w_brush);
                    let op = SelectObject(hdc, w_pen);
                    let _ = Polygon(hdc, &pts);
                    SelectObject(hdc, ob);
                    SelectObject(hdc, op);
                    let _ = DeleteObject(w_brush);
                    let _ = DeleteObject(w_pen);
                }
            }
            MusicDomain::SoundCloud => {
                let accent =
                    ColorConfig::parse_or(&cfg.colors.soundcloud_accent, RgbColor::new(255, 85, 0));
                unsafe {
                    let brush = CreateSolidBrush(COLORREF(accent.to_colorref()));
                    let pen = CreatePen(PS_SOLID, 1, COLORREF(accent.to_colorref()));
                    let old_b = SelectObject(hdc, brush);
                    let old_p = SelectObject(hdc, pen);
                    // Stylized SoundCloud cloud silhouette.
                    let _ = Ellipse(hdc, cx - 1, cy - 4, cx + 6, cy + 4);
                    let _ = Ellipse(hdc, cx - 6, cy - 1, cx + 1, cy + 4);
                    let base = RECT {
                        left: cx - 4,
                        top: cy,
                        right: cx + 4,
                        bottom: cy + 4,
                    };
                    FillRect(hdc, &base, brush);
                    SelectObject(hdc, old_b);
                    SelectObject(hdc, old_p);
                    let _ = DeleteObject(brush);
                    let _ = DeleteObject(pen);
                }
            }
        }
    }

    fn handle_keydown(hwnd: HWND, vk: u16) {
        let effect = APP_CTX.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(ctx) = borrow.as_mut() else {
                return UiEffect::None;
            };
            if !ctx.state.is_search_active() {
                return UiEffect::None;
            }
            if vk == VK_ESCAPE.0 {
                ctx.state.cancel_search()
            } else if vk == VK_RETURN.0 {
                ctx.state.submit_enter()
            } else if vk == VK_UP.0 {
                ctx.state.select_prev_result();
                UiEffect::None
            } else if vk == VK_DOWN.0 {
                ctx.state.select_next_result();
                UiEffect::None
            } else if vk == VK_BACK.0 {
                ctx.state.pop_search_char();
                UiEffect::None
            } else {
                UiEffect::None
            }
        });
        handle_effect(hwnd, effect);
    }

    fn handle_mouse_move(hwnd: HWND, x: i32, y: i32) {
        let changed = APP_CTX.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(ctx) = borrow.as_mut() else {
                return false;
            };
            let layout = compute_layout(&ctx.config, &ctx.state);
            let prev_btn = ctx.state.hovered_button;
            let prev_list = ctx.state.hovered_list_index;

            ctx.state.hovered_button = layout
                .buttons
                .iter()
                .find(|(_, r)| point_in_rect(x, y, r))
                .map(|(id, _)| *id);

            ctx.state.hovered_list_index = layout.list_area.and_then(|lr| {
                if point_in_rect(x, y, &lr) {
                    let idx = ((y - lr.top) / ctx.config.position.list_item_height) as usize;
                    if idx < ctx.state.visible_list_rows() {
                        Some(idx)
                    } else {
                        None
                    }
                } else {
                    None
                }
            });

            ctx.state.hovered_button != prev_btn || ctx.state.hovered_list_index != prev_list
        });
        if changed {
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                paint_overlay(hwnd);
                LRESULT(0)
            }
            WM_APP_HOTKEY => {
                if let Some(action) = HotkeyAction::from_usize(wparam.0) {
                    handle_hotkey(hwnd, action);
                }
                LRESULT(0)
            }
            WM_APP_SEARCH_DONE => {
                APP_CTX.with(|cell| {
                    if let Some(ctx) = cell.borrow_mut().as_mut() {
                        while let Ok(outcome) = ctx.search_rx.try_recv() {
                            ctx.state.apply_search_results(
                                outcome.generation,
                                outcome.domain,
                                outcome.result,
                            );
                        }
                    }
                });
                reposition_window(hwnd);
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_POLL_MEDIA {
                    refresh_media_state();
                    let visible =
                        APP_CTX.with(|c| c.borrow().as_ref().is_some_and(|ctx| ctx.state.visible));
                    if visible {
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                } else if wparam.0 == TIMER_AUTO_HIDE {
                    let in_search = APP_CTX.with(|c| {
                        c.borrow()
                            .as_ref()
                            .is_some_and(|ctx| ctx.state.is_search_active())
                    });
                    if !in_search {
                        hide_overlay(hwnd);
                    }
                } else if wparam.0 == TIMER_REASSERT_HOOK {
                    APP_CTX.with(|cell| {
                        if let Some(ctx) = cell.borrow_mut().as_mut() {
                            if let Some(guard) = ctx.hook_guard.as_mut() {
                                guard.reassert_topmost();
                            }
                        }
                    });
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                handle_keydown(hwnd, wparam.0 as u16);
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    APP_CTX.with(|cell| {
                        if let Some(ctx) = cell.borrow_mut().as_mut() {
                            ctx.state.push_search_char(ch);
                        }
                    });
                    unsafe {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                let should_hide = APP_CTX.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let Some(ctx) = borrow.as_mut() else {
                        return false;
                    };
                    if ctx.state.is_search_active() {
                        ctx.state.cancel_search();
                        true
                    } else {
                        false
                    }
                });
                if should_hide {
                    hide_overlay(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let x = i32::from((lparam.0 & 0xFFFF) as i16);
                let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
                handle_mouse_move(hwnd, x, y);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let x = i32::from((lparam.0 & 0xFFFF) as i16);
                let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
                handle_click(hwnd, x, y);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                if delta > 0 {
                    handle_hotkey(hwnd, HotkeyAction::VolumeUp);
                } else if delta < 0 {
                    handle_hotkey(hwnd, HotkeyAction::VolumeDown);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(windows)]
pub use platform::run_overlay;

//! Comprehensive security and unit test suite for `music-control`.

use music_control::browser::{find_matching_tab_index, is_browser_window_title};
use music_control::config::{
    Anchor, Config, HotkeyConfig, KeyBinding, MusicDomain, RgbColor, MAX_CONFIG_FILE_BYTES,
    MOD_FLAG_SHIFT, MOD_FLAG_WIN,
};
use music_control::hotkey::{HotkeyAction, HotkeyTable};
use music_control::media::{infer_domain_from_hints, MediaSnapshot};
use music_control::search::{
    is_valid_youtube_video_id, parse_soundcloud_html_links, parse_soundcloud_hydration,
    parse_yt_initial_data_html, parse_ytm_innertube_json, sanitize_query, validate_playback_url,
    SearchTrack, MAX_QUERY_LEN,
};
use music_control::state::{OverlayMode, OverlayState, UiEffect};

// ============================================================================
// Security: URL validation (protocol smuggling, command injection, SSRF/hosts)
// ============================================================================

#[test]
fn url_validation_accepts_canonical_youtube_music_and_soundcloud_urls() {
    let ytm = validate_playback_url(
        "https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RD123",
        MusicDomain::YouTubeMusic,
    )
    .expect("valid YTM URL must pass");
    assert_eq!(ytm, "https://music.youtube.com/watch?v=dQw4w9WgXcQ");

    let sc = validate_playback_url(
        "https://soundcloud.com/creo-music/flow?in=creo/sets/all",
        MusicDomain::SoundCloud,
    )
    .expect("valid SoundCloud URL must pass");
    assert_eq!(sc, "https://soundcloud.com/creo-music/flow");
}

#[test]
fn url_validation_rejects_dangerous_schemes_and_injection_payloads() {
    let hostile_urls = [
        "http://music.youtube.com/watch?v=dQw4w9WgXcQ",
        "file:///C:/Windows/System32/cmd.exe",
        "javascript:alert(1)",
        "cmd:/c calc.exe",
        "ms-msdt:/id PCWDiagnostic",
        "data:text/html,<script>alert(1)</script>",
        "\\\\evil.server\\share\\payload.exe",
        "https://music.youtube.com/watch?v=dQw4w9WgXcQ\r\n&calc",
        "https://music.youtube.com/watch?v=dQw4w9WgXcQ && calc",
        "https://user:pass@music.youtube.com/watch?v=dQw4w9WgXcQ",
        "https://music.youtube.com:8443/watch?v=dQw4w9WgXcQ",
        "https://music.youtube.com.evil.com/watch?v=dQw4w9WgXcQ",
        "https://evil.com/watch?v=dQw4w9WgXcQ",
        "https://music.youtube.com/watch?v=../../etc/passwd",
        "https://music.youtube.com/watch?v=short",
        "https://music.youtube.com/channel/UC123456",
    ];

    for bad in hostile_urls {
        assert!(
            validate_playback_url(bad, MusicDomain::YouTubeMusic).is_err(),
            "YTM validator must reject hostile URL: {bad}"
        );
    }

    let hostile_sc = [
        "http://soundcloud.com/artist/track",
        "https://soundcloud.com.evil.com/artist/track",
        "https://soundcloud.com/../Windows/System32",
        "https://soundcloud.com/only-one-segment",
        "https://soundcloud.com/artist/track;calc.exe",
        "https://soundcloud.com/artist/track\"onclick=alert(1)",
        "https://user@soundcloud.com/artist/track",
        "https://soundcloud.com:8443/artist/track",
    ];

    for bad in hostile_sc {
        assert!(
            validate_playback_url(bad, MusicDomain::SoundCloud).is_err(),
            "SoundCloud validator must reject hostile URL: {bad}"
        );
    }
}

#[test]
fn youtube_video_id_validation_is_strict() {
    assert!(is_valid_youtube_video_id("dQw4w9WgXcQ"));
    assert!(is_valid_youtube_video_id("A1b2C3d4-_0"));
    assert!(!is_valid_youtube_video_id("short"));
    assert!(!is_valid_youtube_video_id("too_long_video_id"));
    assert!(!is_valid_youtube_video_id("dQw4w9WgXc$"));
    assert!(!is_valid_youtube_video_id("dQw4w9WgXc/"));
}

// ============================================================================
// Security: Query sanitization & length caps
// ============================================================================

#[test]
fn query_sanitization_strips_control_chars_and_bounds_length() {
    assert_eq!(sanitize_query("   \t\r\n\0  "), None);
    assert_eq!(
        sanitize_query("  Katachi\0\r\n  Made   In Abyss  "),
        Some("Katachi Made In Abyss".to_string())
    );

    let oversized = "a".repeat(MAX_QUERY_LEN + 200);
    let sanitized = sanitize_query(&oversized).expect("non-empty query");
    assert_eq!(sanitized.chars().count(), MAX_QUERY_LEN);
}

// ============================================================================
// Security & correctness: Config parsing, bounds clamping, and colors
// ============================================================================

#[test]
fn config_rejects_oversized_input_and_clamps_extreme_values() {
    let huge = "a".repeat((MAX_CONFIG_FILE_BYTES as usize) + 1);
    assert!(Config::from_toml_str(&huge).is_err());

    let extreme_toml = r#"
[font]
family = "Consolas\u0000\u0007SuperLongFontNameExceedingWin32Limit123456"
title_size = 9999
button_size = -50
weight = 5000

[position]
width = 999999
title_bar_height = 1
button_height = 500
opacity = 0
offset_x = 999999
offset_y = -999999

[behavior]
volume_step = 200
max_search_results = 999
search_timeout_ms = 99999999
poll_interval_ms = 1
"#;

    let cfg = Config::from_toml_str(extreme_toml).expect("valid TOML should parse and clamp");
    assert!(!cfg.font.family.contains('\0'));
    assert!(cfg.font.family.chars().count() <= 31);
    assert_eq!(cfg.font.title_size, 48);
    assert_eq!(cfg.font.button_size, 8);
    assert_eq!(cfg.font.weight, 900);
    assert_eq!(cfg.position.width, 1600);
    assert_eq!(cfg.position.title_bar_height, 16);
    assert_eq!(cfg.position.button_height, 96);
    assert_eq!(cfg.position.opacity, 40);
    assert_eq!(cfg.behavior.volume_step, 25);
    assert_eq!(cfg.behavior.max_search_results, 15);
    assert_eq!(cfg.behavior.search_timeout_ms, 30_000);
    assert_eq!(cfg.behavior.poll_interval_ms, 100);
}

#[test]
fn color_parsing_and_window_positioning_work_for_all_anchors() {
    let col = RgbColor::from_hex("#FF0033").expect("valid hex");
    assert_eq!(col, RgbColor::new(255, 0, 51));
    assert_eq!(col.to_colorref(), 0x0033_00FF);
    assert_eq!(RgbColor::from_hex("invalid"), None);
    assert_eq!(RgbColor::from_hex("#12345"), None);

    let mut cfg = Config::default();
    cfg.position.anchor = Anchor::TopCenter;
    cfg.position.offset_x = 0;
    cfg.position.offset_y = 36;
    let (x, y) = cfg.compute_window_origin(1920, 1080, 420, 76);
    assert_eq!((x, y), (750, 36));

    cfg.position.anchor = Anchor::BottomRight;
    cfg.position.offset_x = -20;
    cfg.position.offset_y = -40;
    let (x2, y2) = cfg.compute_window_origin(1920, 1080, 420, 76);
    assert_eq!((x2, y2), (1480, 964));
}

// ============================================================================
// Hotkey parsing and lookup table
// ============================================================================

#[test]
fn default_hotkeys_and_aliases_parse_correctly() {
    let table = HotkeyTable::from_config(&HotkeyConfig::default());
    assert_eq!(table.len(), 7);
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN, u32::from(b'P')),
        Some(HotkeyAction::PlayPause)
    );
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN, 0xBE),
        Some(HotkeyAction::NextTrack)
    );
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN, 0xBC),
        Some(HotkeyAction::PreviousTrack)
    );
    // Win+> (Win+Shift+.) and Win+< (Win+Shift+,) for volume control
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN | MOD_FLAG_SHIFT, 0xBE),
        Some(HotkeyAction::VolumeUp)
    );
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN | MOD_FLAG_SHIFT, 0xBC),
        Some(HotkeyAction::VolumeDown)
    );
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN, 0xBF),
        Some(HotkeyAction::Search)
    );
    assert_eq!(
        table.match_binding(MOD_FLAG_WIN | MOD_FLAG_SHIFT, u32::from(b'M')),
        Some(HotkeyAction::ToggleOverlay)
    );

    // Standalone hardware media keys are allowed without modifiers.
    let media_key = KeyBinding::parse("MediaPlayPause").expect("standalone media key");
    assert_eq!(media_key.modifiers, 0);
    assert_eq!(media_key.vk, 0xB3);

    // Aliases ("WinLogon+LArrow") remain supported for custom configs.
    let alias = KeyBinding::parse("WinLogon+LArrow").expect("alias should parse");
    assert_eq!(alias.modifiers, MOD_FLAG_WIN);
    assert_eq!(alias.vk, 0x25);

    // Reject modifier-less normal keys or malformed bindings.
    assert_eq!(KeyBinding::parse("P"), None);
    assert_eq!(KeyBinding::parse("Win+P+Q"), None);
    assert_eq!(KeyBinding::parse(""), None);
}

#[test]
fn compact_defaults_use_jetbrains_mono_nerd_font_10px() {
    let cfg = Config::default();
    assert_eq!(cfg.font.family, "JetBrainsMono NF");
    assert_eq!(cfg.font.title_size, 10);
    assert_eq!(cfg.font.button_size, 10);
    assert_eq!(cfg.font.search_size, 10);
    assert_eq!(cfg.font.list_size, 10);
    assert_eq!(cfg.position.width, 300);
    assert_eq!(cfg.position.title_bar_height, 20);
    assert_eq!(cfg.position.button_height, 20);

    let default_path = Config::default_path();
    assert_eq!(
        default_path.file_name().and_then(|n| n.to_str()),
        Some("config.toml")
    );
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.is_empty() {
            assert!(!default_path.starts_with(appdata));
        }
    }
}

#[test]
fn browser_tab_matching_targets_only_playing_music_tab() {
    assert!(is_browser_window_title(
        "Wikipedia, the free encyclopedia - Vivaldi"
    ));
    assert!(is_browser_window_title("YouTube Music - Google Chrome"));
    assert!(!is_browser_window_title("Notepad"));

    let tabs = vec![
        "Wikipedia, the free encyclopedia".to_string(),
        "Katachi | Made In Abyss Manga Music Video - YouTube Music".to_string(),
        "GitHub - music-control".to_string(),
    ];

    // Matches the exact background YouTube Music tab, never Wikipedia.
    assert_eq!(
        find_matching_tab_index(&tabs, "Katachi", MusicDomain::YouTubeMusic),
        Some(1)
    );

    // Falls back to domain keyword when track title is empty.
    assert_eq!(
        find_matching_tab_index(&tabs, "", MusicDomain::YouTubeMusic),
        Some(1)
    );

    // Returns None when no matching music tab exists (never closes unrelated tabs).
    let non_music_tabs = vec![
        "Wikipedia, the free encyclopedia".to_string(),
        "Rust Documentation".to_string(),
    ];
    assert_eq!(
        find_matching_tab_index(&non_music_tabs, "", MusicDomain::SoundCloud),
        None
    );
}

// ============================================================================
// Domain detection
// ============================================================================

#[test]
fn domain_detection_prefers_playing_window_and_defaults_to_youtube_music() {
    let windows = vec![
        "Wikipedia - Vivaldi".to_string(),
        "Flow by Creo | Free Listening on SoundCloud - Vivaldi".to_string(),
    ];

    assert_eq!(
        infer_domain_from_hints("vivaldi.exe", "Flow", &windows, MusicDomain::YouTubeMusic),
        MusicDomain::SoundCloud
    );

    // When nothing is playing and no music tabs exist, defaults to YouTube Music.
    assert_eq!(
        infer_domain_from_hints(
            "",
            "",
            &["Wikipedia - Vivaldi".to_string()],
            MusicDomain::YouTubeMusic
        ),
        MusicDomain::YouTubeMusic
    );

    // Display title formatting
    let snap = MediaSnapshot {
        title: "Katachi".into(),
        artist: "Riko Azuna".into(),
        is_playing: true,
        source_app: "vivaldi.exe".into(),
        domain: MusicDomain::YouTubeMusic,
        volume_percent: 60,
        is_muted: false,
    };
    assert_eq!(snap.display_title(), "Katachi - Riko Azuna");
}

// ============================================================================
// Search parsers (valid + malicious/corrupt payloads)
// ============================================================================

#[test]
fn ytm_innertube_parser_extracts_valid_tracks_and_drops_hostile_ids() {
    let payload = r#"{
      "contents": [
        {
          "musicResponsiveListItemRenderer": {
            "playlistItemData": { "videoId": "dQw4w9WgXcQ" },
            "flexColumns": [
              { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{"text": "Ventaurus"}] } } },
              { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{"text": "Song"}, {"text": " • "}, {"text": "CyNoXide"}] } } }
            ]
          }
        },
        {
          "musicResponsiveListItemRenderer": {
            "playlistItemData": { "videoId": "../evil;cmd" },
            "flexColumns": [
              { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{"text": "Bad Track"}] } } }
            ]
          }
        }
      ]
    }"#;

    let tracks = parse_ytm_innertube_json(payload, 5);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].display_label(), "Ventaurus - CyNoXide");
    assert_eq!(
        tracks[0].url,
        "https://music.youtube.com/watch?v=dQw4w9WgXcQ"
    );

    // Malformed JSON never panics
    assert!(parse_ytm_innertube_json("{not valid json", 5).is_empty());
}

#[test]
fn yt_initial_data_and_soundcloud_parsers_filter_hostile_urls() {
    let yt_html = r#"<html><script>var ytInitialData = {"videoRenderer":{"videoId":"AbCdEf12345","title":{"runs":[{"text":"Flow"}]},"ownerText":{"runs":[{"text":"Creo"}]}}};</script></html>"#;
    let yt_tracks = parse_yt_initial_data_html(yt_html, 5);
    assert_eq!(yt_tracks.len(), 1);
    assert_eq!(yt_tracks[0].display_label(), "Flow - Creo");

    let sc_html = r#"<script>window.__sc_hydration = [
      {"kind":"track","title":"Flow","permalink_url":"https://soundcloud.com/creo/flow","user":{"username":"Creo"}},
      {"kind":"track","title":"Evil","permalink_url":"javascript:alert(1)","user":{"username":"Bad"}}
    ];</script>"#;
    let sc_tracks = parse_soundcloud_hydration(sc_html, 5);
    assert_eq!(sc_tracks.len(), 1);
    assert_eq!(sc_tracks[0].url, "https://soundcloud.com/creo/flow");

    let sc_ssr = r#"<ul><li><h2><a href="/creo/flow">Flow &amp; Rhythm</a></h2></li><li><h2><a href="/../evil">Bad</a></h2></li></ul>"#;
    let ssr_tracks = parse_soundcloud_html_links(sc_ssr, 5);
    assert_eq!(ssr_tracks.len(), 1);
    assert_eq!(ssr_tracks[0].title, "Flow & Rhythm");
}

// ============================================================================
// Overlay UI state machine (full Search -> Select -> Play & Hide lifecycle)
// ============================================================================

#[test]
fn search_state_machine_full_flow_and_escape_cancellation() {
    let cfg = Config::default();
    let mut state = OverlayState::new(&cfg);
    state.media.domain = MusicDomain::SoundCloud;

    // 1. Trigger Win+/
    state.enter_search();
    assert!(state.visible);
    assert_eq!(
        state.mode,
        OverlayMode::SearchInput {
            domain: MusicDomain::SoundCloud
        }
    );

    // 2. Type query (control chars ignored)
    for ch in "Flow\0\n".chars() {
        state.push_search_char(ch);
    }
    assert_eq!(state.search_query, "Flow");

    // 3. Press Enter -> triggers search
    let effect = state.submit_enter();
    assert_eq!(
        effect,
        UiEffect::RunSearch {
            domain: MusicDomain::SoundCloud,
            query: "Flow".to_string(),
        }
    );
    let gen = state.search_generation;

    // 4. Stale search response is ignored
    state.apply_search_results(gen.wrapping_sub(1), MusicDomain::SoundCloud, Ok(vec![]));
    assert!(matches!(state.mode, OverlayMode::Searching { .. }));

    // 5. Real results arrive
    let tracks = vec![
        SearchTrack {
            title: "Ventaurus".into(),
            artist: "CyNoXide".into(),
            url: "https://soundcloud.com/cynoxide/ventaurus".into(),
            domain: MusicDomain::SoundCloud,
        },
        SearchTrack {
            title: "Flow".into(),
            artist: "Creo".into(),
            url: "https://soundcloud.com/creo/flow".into(),
            domain: MusicDomain::SoundCloud,
        },
    ];
    state.apply_search_results(gen, MusicDomain::SoundCloud, Ok(tracks.clone()));
    assert_eq!(state.visible_list_rows(), 2);

    // 6. Navigate DownArrow -> selects index 1 ("Flow - Creo")
    state.select_next_result();
    // 7. Press Enter -> returns PlayTrackAndHide and hides UI
    let play_effect = state.submit_enter();
    assert_eq!(play_effect, UiEffect::PlayTrackAndHide(tracks[1].clone()));
    assert!(!state.visible);
    assert_eq!(state.mode, OverlayMode::Normal);

    // 8. Escape cancels search cleanly
    state.enter_search();
    assert_eq!(state.cancel_search(), UiEffect::HideOverlay);
    assert!(!state.visible);
}

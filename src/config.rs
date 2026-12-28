//! Configuration loading, validation, and sanitization for `music-control`.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum allowed configuration file size (64 KiB) to prevent memory exhaustion.
pub const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;

/// Modifier bitflags for parsed hotkeys.
pub const MOD_FLAG_WIN: u8 = 0b0001;
pub const MOD_FLAG_CTRL: u8 = 0b0010;
pub const MOD_FLAG_ALT: u8 = 0b0100;
pub const MOD_FLAG_SHIFT: u8 = 0b1000;
pub const MOD_FLAG_FN: u8 = 0b0001_0000;

/// Default virtual key code used to detect software/remapped `Fn` key events (`0xFF`).
pub const DEFAULT_FN_VK: u32 = 0xFF;

/// Supported music domains for background detection and search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MusicDomain {
    #[default]
    #[serde(rename = "youtube_music", alias = "you_tube_music")]
    YouTubeMusic,
    #[serde(rename = "soundcloud", alias = "sound_cloud")]
    SoundCloud,
}

impl MusicDomain {
    /// Short badge label displayed when rendering the domain icon.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::YouTubeMusic => "YTM",
            Self::SoundCloud => "SC",
        }
    }

    /// Human-readable domain display name.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::YouTubeMusic => "YouTube Music",
            Self::SoundCloud => "SoundCloud",
        }
    }
}

/// Screen anchor point for overlay positioning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    #[default]
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
    Custom,
}

/// Direction in which the search results list expands relative to the search bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ListDirection {
    #[default]
    Below,
    Above,
}

/// Parsed RGB color with Win32 `COLORREF` (`0x00BBGGRR`) conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#RRGGBB` or `RRGGBB` hex strings.
    #[must_use]
    pub fn from_hex(input: &str) -> Option<Self> {
        let hex = input.trim().strip_prefix('#').unwrap_or(input.trim());
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    /// Converts to Win32 `COLORREF` (`0x00BBGGRR`).
    #[must_use]
    pub const fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

/// Color palette configuration (all hex `#RRGGBB`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorConfig {
    pub background: String,
    pub surface: String,
    pub surface_hover: String,
    pub surface_active: String,
    pub text_primary: String,
    pub text_muted: String,
    pub selection_bg: String,
    pub selection_text: String,
    pub border: String,
    pub icon: String,
    pub youtube_music_accent: String,
    pub soundcloud_accent: String,
    pub transparent_key: String,
}

impl Default for ColorConfig {
    fn default() -> Self {
        Self {
            background: "#0A0A0A".to_string(),
            surface: "#0A0A0A".to_string(),
            surface_hover: "#222222".to_string(),
            surface_active: "#333333".to_string(),
            text_primary: "#FFFFFF".to_string(),
            text_muted: "#A0A0A0".to_string(),
            selection_bg: "#262626".to_string(),
            selection_text: "#FFFFFF".to_string(),
            border: "#3A3A3A".to_string(),
            icon: "#FFFFFF".to_string(),
            youtube_music_accent: "#FF0033".to_string(),
            soundcloud_accent: "#FF5500".to_string(),
            transparent_key: "#010101".to_string(),
        }
    }
}

impl ColorConfig {
    #[must_use]
    pub fn parse_or(value: &str, fallback: RgbColor) -> RgbColor {
        RgbColor::from_hex(value).unwrap_or(fallback)
    }
}

/// Typography configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub family: String,
    pub title_size: i32,
    pub button_size: i32,
    pub search_size: i32,
    pub list_size: i32,
    pub weight: i32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: "JetBrainsMono NF".to_string(),
            title_size: 10,
            button_size: 10,
            search_size: 10,
            list_size: 10,
            weight: 400,
        }
    }
}

/// Window positioning and layout metrics.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PositionConfig {
    pub anchor: Anchor,
    pub offset_x: i32,
    pub offset_y: i32,
    pub width: i32,
    pub title_bar_height: i32,
    pub button_height: i32,
    pub button_gap: i32,
    pub row_gap: i32,
    pub list_item_height: i32,
    pub opacity: u8,
    pub search_list_direction: ListDirection,
}

impl Default for PositionConfig {
    fn default() -> Self {
        Self {
            anchor: Anchor::TopCenter,
            offset_x: 0,
            offset_y: 30,
            width: 300,
            title_bar_height: 20,
            button_height: 20,
            button_gap: 6,
            row_gap: 4,
            list_item_height: 18,
            opacity: 245,
            search_list_direction: ListDirection::Below,
        }
    }
}

/// Global hotkey bindings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Virtual-key code treated as the `Fn` modifier when exposed by the keyboard/remapper
    /// (default `0xFF`, or e.g. `0x87` for `F24`). Standard extended scancode `0x63` is also detected.
    pub fn_key_vk: u32,
    pub play_pause: String,
    pub next_track: String,
    pub previous_track: String,
    pub volume_up: String,
    pub volume_down: String,
    pub search: String,
    pub toggle_overlay: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            fn_key_vk: DEFAULT_FN_VK,
            play_pause: "Win+P".to_string(),
            next_track: "Win+.".to_string(),
            previous_track: "Win+,".to_string(),
            volume_up: "Win+>".to_string(),
            volume_down: "Win+<".to_string(),
            search: "Win+/".to_string(),
            toggle_overlay: "Win+Shift+M".to_string(),
        }
    }
}

/// Runtime behavior settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BehaviorConfig {
    pub volume_step: u8,
    pub auto_hide_ms: u32,
    pub default_domain: MusicDomain,
    pub max_search_results: usize,
    pub search_timeout_ms: u64,
    pub poll_interval_ms: u32,
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            volume_step: 5,
            auto_hide_ms: 3500,
            default_domain: MusicDomain::YouTubeMusic,
            max_search_results: 6,
            search_timeout_ms: 8000,
            poll_interval_ms: 500,
        }
    }
}

/// Root configuration structure.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub colors: ColorConfig,
    pub font: FontConfig,
    pub position: PositionConfig,
    pub hotkeys: HotkeyConfig,
    pub behavior: BehaviorConfig,
}

/// Parsed keybinding representation (`modifiers` bitmask + Win32 virtual key code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    pub modifiers: u8,
    pub vk: u32,
}

impl KeyBinding {
    /// Parses strings like `"Win+P"`, `"Win+."`, `"Win+,"`, `"Win+/"`, `"Win+Right"`, `"Win+Shift+M"`.
    #[must_use]
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return None;
        }

        let mut modifiers: u8 = 0;
        let mut vk: Option<u32> = None;

        for raw_part in trimmed.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                return None;
            }
            match part.to_ascii_lowercase().as_str() {
                "fn" | "function" => {
                    modifiers |= MOD_FLAG_FN;
                }
                "win" | "winlogon" | "winlogo" | "super" | "meta" => {
                    modifiers |= MOD_FLAG_WIN;
                }
                "ctrl" | "control" => {
                    modifiers |= MOD_FLAG_CTRL;
                }
                "alt" => {
                    modifiers |= MOD_FLAG_ALT;
                }
                "shift" => {
                    modifiers |= MOD_FLAG_SHIFT;
                }
                other => {
                    if vk.is_some() {
                        // Multiple non-modifier keys in one binding are invalid.
                        return None;
                    }
                    // Shifted punctuation aliases: `<` = Shift + `,`, `>` = Shift + `.`
                    let parsed_vk = match other {
                        "<" | "lt" => {
                            modifiers |= MOD_FLAG_SHIFT;
                            Some(0xBC) // VK_OEM_COMMA
                        }
                        ">" | "gt" => {
                            modifiers |= MOD_FLAG_SHIFT;
                            Some(0xBE) // VK_OEM_PERIOD
                        }
                        _ => parse_virtual_key(other),
                    };
                    vk = parsed_vk;
                    vk?;
                }
            }
        }

        let vk = vk?;
        // Allow standalone hardware media keys without requiring a modifier.
        if modifiers == 0 && !is_standalone_media_vk(vk) {
            return None;
        }

        Some(Self { modifiers, vk })
    }
}

/// Returns `true` for dedicated media/volume hardware keys that can be bound without a modifier.
#[must_use]
pub const fn is_standalone_media_vk(vk: u32) -> bool {
    matches!(vk, 0xAD..=0xB3)
}

/// Maps key token names to Win32 Virtual-Key codes.
#[must_use]
pub fn parse_virtual_key(token: &str) -> Option<u32> {
    if token.len() == 1 {
        let ch = token.bytes().next()?;
        return match ch {
            b'a'..=b'z' => Some(u32::from(ch.to_ascii_uppercase())),
            b'0'..=b'9' => Some(u32::from(ch)),
            b'.' => Some(0xBE), // VK_OEM_PERIOD
            b',' => Some(0xBC), // VK_OEM_COMMA
            b'/' => Some(0xBF), // VK_OEM_2
            b';' => Some(0xBA), // VK_OEM_1
            b'-' => Some(0xBD), // VK_OEM_MINUS
            b'=' => Some(0xBB), // VK_OEM_PLUS
            b'[' => Some(0xDB), // VK_OEM_4
            b']' => Some(0xDD), // VK_OEM_6
            _ => None,
        };
    }

    match token {
        "left" | "larrow" | "leftarrow" => Some(0x25), // VK_LEFT
        "up" | "uarrow" | "uparrow" => Some(0x26),     // VK_UP
        "right" | "rarrow" | "rightarrow" => Some(0x27), // VK_RIGHT
        "down" | "darrow" | "downarrow" => Some(0x28), // VK_DOWN
        "period" | "dot" => Some(0xBE),                // VK_OEM_PERIOD
        "comma" => Some(0xBC),                         // VK_OEM_COMMA
        "slash" => Some(0xBF),                         // VK_OEM_2
        "space" => Some(0x20),                         // VK_SPACE
        "enter" | "return" => Some(0x0D),              // VK_RETURN
        "esc" | "escape" => Some(0x1B),                // VK_ESCAPE
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        "f13" => Some(0x7C),
        "f14" => Some(0x7D),
        "f15" => Some(0x7E),
        "f16" => Some(0x7F),
        "f17" => Some(0x80),
        "f18" => Some(0x81),
        "f19" => Some(0x82),
        "f20" => Some(0x83),
        "f21" => Some(0x84),
        "f22" => Some(0x85),
        "f23" => Some(0x86),
        "f24" => Some(0x87),
        "volumemute" | "mute" => Some(0xAD),
        "volumedown" => Some(0xAE),
        "volumeup" => Some(0xAF),
        "medianext" | "nexttrack" => Some(0xB0),
        "mediaprev" | "prevtrack" => Some(0xB1),
        "mediastop" => Some(0xB2),
        "mediaplaypause" | "playpause" => Some(0xB3),
        _ => None,
    }
}

impl Config {
    /// Clamps all numeric values and sanitizes string fields to safe bounds.
    pub fn sanitize(&mut self) {
        self.font.family = sanitize_font_family(&self.font.family);
        self.font.title_size = self.font.title_size.clamp(8, 48);
        self.font.button_size = self.font.button_size.clamp(8, 48);
        self.font.search_size = self.font.search_size.clamp(8, 48);
        self.font.list_size = self.font.list_size.clamp(8, 48);
        self.font.weight = self.font.weight.clamp(100, 900);

        self.position.width = self.position.width.clamp(180, 1600);
        self.position.title_bar_height = self.position.title_bar_height.clamp(16, 96);
        self.position.button_height = self.position.button_height.clamp(16, 96);
        self.position.button_gap = self.position.button_gap.clamp(2, 48);
        self.position.row_gap = self.position.row_gap.clamp(2, 48);
        self.position.list_item_height = self.position.list_item_height.clamp(14, 72);
        self.position.opacity = self.position.opacity.clamp(40, 255);
        self.position.offset_x = self.position.offset_x.clamp(-4096, 4096);
        self.position.offset_y = self.position.offset_y.clamp(-4096, 4096);

        self.behavior.volume_step = self.behavior.volume_step.clamp(1, 25);
        self.behavior.auto_hide_ms = self.behavior.auto_hide_ms.min(600_000);
        self.behavior.max_search_results = self.behavior.max_search_results.clamp(1, 15);
        self.behavior.search_timeout_ms = self.behavior.search_timeout_ms.clamp(1000, 30_000);
        self.behavior.poll_interval_ms = self.behavior.poll_interval_ms.clamp(100, 5000);
    }

    /// Parses configuration from a TOML string and sanitizes all fields.
    ///
    /// # Errors
    /// Returns an error if the TOML syntax is invalid.
    pub fn from_toml_str(content: &str) -> Result<Self, String> {
        if content.len() as u64 > MAX_CONFIG_FILE_BYTES {
            return Err(format!(
                "config exceeds maximum allowed size ({MAX_CONFIG_FILE_BYTES} bytes)"
            ));
        }
        let mut cfg: Self = toml::from_str(content).map_err(|e| format!("invalid TOML: {e}"))?;
        cfg.sanitize();
        Ok(cfg)
    }

    /// Resolves the default configuration file path in the local project/application folder
    /// (`config.toml` alongside the project root or executable — never `%APPDATA%`).
    #[must_use]
    pub fn default_path() -> PathBuf {
        if let Ok(cwd) = std::env::current_dir() {
            if cwd.join("config.toml").exists() || cwd.join("Cargo.toml").exists() {
                return cwd.join("config.toml");
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                // If launched from target/{release,debug}, resolve to the repository root folder.
                if let Some(target_dir) = exe_dir.parent() {
                    if target_dir.file_name().and_then(|n| n.to_str()) == Some("target") {
                        if let Some(repo_root) = target_dir.parent() {
                            if repo_root.join("Cargo.toml").exists() {
                                return repo_root.join("config.toml");
                            }
                        }
                    }
                }
                return exe_dir.join("config.toml");
            }
        }
        PathBuf::from("config.toml")
    }

    /// Loads config from `path`, creating a default config file if it does not exist.
    #[must_use]
    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(meta) = fs::metadata(path) {
            if meta.len() > MAX_CONFIG_FILE_BYTES {
                return Self::default();
            }
            if let Ok(raw) = fs::read_to_string(path) {
                if let Ok(cfg) = Self::from_toml_str(&raw) {
                    return cfg;
                }
            }
            return Self::default();
        }

        let default_cfg = Self::default();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = toml::to_string_pretty(&default_cfg) {
            let _ = fs::write(path, serialized);
        }
        default_cfg
    }

    /// Computes the `(x, y)` top-left window coordinates given screen dimensions and window size.
    #[must_use]
    pub fn compute_window_origin(
        &self,
        screen_width: i32,
        screen_height: i32,
        win_width: i32,
        win_height: i32,
    ) -> (i32, i32) {
        let base = match self.position.anchor {
            Anchor::TopLeft | Anchor::Custom => (0, 0),
            Anchor::TopCenter => ((screen_width - win_width) / 2, 0),
            Anchor::TopRight => (screen_width - win_width, 0),
            Anchor::BottomLeft => (0, screen_height - win_height),
            Anchor::BottomCenter => ((screen_width - win_width) / 2, screen_height - win_height),
            Anchor::BottomRight => (screen_width - win_width, screen_height - win_height),
        };
        let x = (base.0 + self.position.offset_x).clamp(0, (screen_width - win_width).max(0));
        let y = (base.1 + self.position.offset_y).clamp(0, (screen_height - win_height).max(0));
        (x, y)
    }
}

/// Sanitizes font family names (removes control characters, limits length to 31 chars for Win32 `LF_FACESIZE`).
fn sanitize_font_family(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .take(31)
        .collect();
    if cleaned.trim().is_empty() {
        "JetBrainsMono NF".to_string()
    } else {
        cleaned.trim().to_string()
    }
}

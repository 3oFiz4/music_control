//! Music search backends (YouTube Music and SoundCloud) with strict URL and input validation.

use crate::config::MusicDomain;
use serde_json::Value;
use std::fmt;
use std::io::Read;
use std::time::Duration;
use url::Url;

/// Maximum characters allowed in a search query.
pub const MAX_QUERY_LEN: usize = 128;

/// Maximum bytes read from an HTTP search response (2 MiB) to bound memory usage.
pub const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// A single selectable track returned by a music search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTrack {
    pub title: String,
    pub artist: String,
    pub url: String,
    pub domain: MusicDomain,
}

impl SearchTrack {
    /// Formats the track row for display in the search results list (`"Title - Artist"`).
    #[must_use]
    pub fn display_label(&self) -> String {
        let title = self.title.trim();
        let artist = self.artist.trim();
        if artist.is_empty() || title.to_lowercase().contains(&artist.to_lowercase()) {
            title.to_string()
        } else {
            format!("{title} - {artist}")
        }
    }
}

/// Errors that can occur during query validation, search, or URL launching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    EmptyQuery,
    Network(String),
    InvalidUrl(String),
    Parse(String),
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "search query is empty"),
            Self::Network(msg) => write!(f, "network error: {msg}"),
            Self::InvalidUrl(msg) => write!(f, "invalid playback URL: {msg}"),
            Self::Parse(msg) => write!(f, "failed to parse search results: {msg}"),
        }
    }
}

impl std::error::Error for SearchError {}

/// Sanitizes user search input: removes control chars, collapses whitespace, and enforces max length.
#[must_use]
pub fn sanitize_query(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(MAX_QUERY_LEN).collect();
    let final_str = truncated.trim().to_string();
    if final_str.is_empty() {
        None
    } else {
        Some(final_str)
    }
}

/// Validates a YouTube video ID (strictly 11 ASCII `[A-Za-z0-9_-]` characters).
#[must_use]
pub fn is_valid_youtube_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Strictly validates that a playback URL is a safe HTTPS URL for the given domain.
///
/// Prevents protocol smuggling (`file://`, `javascript:`, `cmd:`, `ms-msdt:`),
/// embedded credentials, path traversal, and off-domain redirects.
///
/// # Errors
/// Returns `SearchError::InvalidUrl` if the URL fails any security check.
pub fn validate_playback_url(raw_url: &str, domain: MusicDomain) -> Result<String, SearchError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(SearchError::InvalidUrl("URL length out of bounds".into()));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SearchError::InvalidUrl(
            "URL contains forbidden control or whitespace characters".into(),
        ));
    }
    if trimmed.contains("..") || trimmed.contains('\\') {
        return Err(SearchError::InvalidUrl(
            "URL contains forbidden path traversal or backslash sequence".into(),
        ));
    }

    let parsed =
        Url::parse(trimmed).map_err(|e| SearchError::InvalidUrl(format!("malformed URL: {e}")))?;

    if parsed.scheme() != "https" {
        return Err(SearchError::InvalidUrl(format!(
            "scheme '{}' is not allowed (only https)",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SearchError::InvalidUrl(
            "URL must not contain credentials".into(),
        ));
    }
    if parsed.port().is_some() {
        return Err(SearchError::InvalidUrl(
            "explicit ports are not allowed".into(),
        ));
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| SearchError::InvalidUrl("URL missing host".into()))?
        .to_ascii_lowercase();

    match domain {
        MusicDomain::YouTubeMusic => {
            if host != "music.youtube.com" && host != "www.youtube.com" {
                return Err(SearchError::InvalidUrl(format!(
                    "host '{host}' is not allowed for YouTube Music"
                )));
            }
            if parsed.path() != "/watch" {
                return Err(SearchError::InvalidUrl(
                    "YouTube Music playback URL must use /watch".into(),
                ));
            }
            let video_id = parsed
                .query_pairs()
                .find(|(k, _)| k == "v")
                .map(|(_, v)| v.into_owned())
                .ok_or_else(|| SearchError::InvalidUrl("missing 'v' query parameter".into()))?;
            if !is_valid_youtube_video_id(&video_id) {
                return Err(SearchError::InvalidUrl("invalid YouTube video ID".into()));
            }
            Ok(format!("https://music.youtube.com/watch?v={video_id}"))
        }
        MusicDomain::SoundCloud => {
            if host != "soundcloud.com" && host != "m.soundcloud.com" {
                return Err(SearchError::InvalidUrl(format!(
                    "host '{host}' is not allowed for SoundCloud"
                )));
            }
            let segments: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.filter(|seg| !seg.is_empty()).collect())
                .unwrap_or_default();
            if segments.len() < 2 {
                return Err(SearchError::InvalidUrl(
                    "SoundCloud URL must contain artist and track path segments".into(),
                ));
            }
            if segments.iter().any(|s| *s == "." || *s == "..") {
                return Err(SearchError::InvalidUrl(
                    "path traversal segment rejected".into(),
                ));
            }
            if !segments.iter().all(|seg| {
                seg.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' || b == b'%'
                })
            }) {
                return Err(SearchError::InvalidUrl(
                    "SoundCloud path contains forbidden characters".into(),
                ));
            }
            Ok(format!(
                "https://soundcloud.com/{}/{}",
                segments[0], segments[1]
            ))
        }
    }
}

/// Searches the target `domain` for tracks matching `raw_query`.
///
/// # Errors
/// Returns `SearchError` if the query is empty or the network request fails.
pub fn search_music(
    domain: MusicDomain,
    raw_query: &str,
    max_results: usize,
    timeout_ms: u64,
) -> Result<Vec<SearchTrack>, SearchError> {
    let query = sanitize_query(raw_query).ok_or(SearchError::EmptyQuery)?;
    let limit = max_results.clamp(1, 15);
    let timeout = Duration::from_millis(timeout_ms.clamp(1000, 30_000));

    match domain {
        MusicDomain::YouTubeMusic => search_youtube_music(&query, limit, timeout),
        MusicDomain::SoundCloud => search_soundcloud(&query, limit, timeout),
    }
}

fn build_http_agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")
        .build()
}

fn read_bounded_body(response: ureq::Response) -> Result<String, SearchError> {
    let mut reader = response.into_reader().take(MAX_RESPONSE_BYTES);
    let mut buf = String::new();
    reader
        .read_to_string(&mut buf)
        .map_err(|e| SearchError::Network(format!("failed reading response body: {e}")))?;
    Ok(buf)
}

fn search_youtube_music(
    query: &str,
    max_results: usize,
    timeout: Duration,
) -> Result<Vec<SearchTrack>, SearchError> {
    let agent = build_http_agent(timeout);

    // Primary: YouTube Music Innertube search endpoint (no API key required).
    let payload = serde_json::json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20240601.01.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "query": query
    });

    if let Ok(resp) = agent
        .post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false")
        .set("Content-Type", "application/json")
        .set("Origin", "https://music.youtube.com")
        .send_string(&payload.to_string())
    {
        if let Ok(body) = read_bounded_body(resp) {
            let tracks = parse_ytm_innertube_json(&body, max_results);
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }
    }

    // Fallback: YouTube HTML search page `ytInitialData`.
    let mut search_url = Url::parse("https://www.youtube.com/results")
        .map_err(|e| SearchError::InvalidUrl(e.to_string()))?;
    search_url
        .query_pairs_mut()
        .append_pair("search_query", query);

    let resp = agent
        .get(search_url.as_str())
        .call()
        .map_err(|e| SearchError::Network(e.to_string()))?;
    let html = read_bounded_body(resp)?;
    Ok(parse_yt_initial_data_html(&html, max_results))
}

fn search_soundcloud(
    query: &str,
    max_results: usize,
    timeout: Duration,
) -> Result<Vec<SearchTrack>, SearchError> {
    let agent = build_http_agent(timeout);
    let mut search_url = Url::parse("https://soundcloud.com/search/sounds")
        .map_err(|e| SearchError::InvalidUrl(e.to_string()))?;
    search_url.query_pairs_mut().append_pair("q", query);

    let resp = agent
        .get(search_url.as_str())
        .call()
        .map_err(|e| SearchError::Network(e.to_string()))?;
    let html = read_bounded_body(resp)?;

    let tracks = parse_soundcloud_hydration(&html, max_results);
    if !tracks.is_empty() {
        return Ok(tracks);
    }

    Ok(parse_soundcloud_html_links(&html, max_results))
}

/// Parses YouTube Music Innertube JSON responses into validated `SearchTrack` entries.
#[must_use]
pub fn parse_ytm_innertube_json(json_str: &str, max_results: usize) -> Vec<SearchTrack> {
    let Ok(root) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_ytm_renderers(&root, &mut out, max_results);
    out
}

fn collect_ytm_renderers(node: &Value, out: &mut Vec<SearchTrack>, max_results: usize) {
    if out.len() >= max_results {
        return;
    }
    match node {
        Value::Object(map) => {
            if let Some(renderer) = map.get("musicResponsiveListItemRenderer") {
                if let Some(track) = extract_ytm_item(renderer) {
                    if !out.iter().any(|existing| existing.url == track.url) {
                        out.push(track);
                    }
                    if out.len() >= max_results {
                        return;
                    }
                }
            }
            for val in map.values() {
                collect_ytm_renderers(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        Value::Array(arr) => {
            for val in arr {
                collect_ytm_renderers(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        _ => {}
    }
}

fn extract_ytm_item(renderer: &Value) -> Option<SearchTrack> {
    let video_id = find_first_string_field(renderer, "videoId")?;
    if !is_valid_youtube_video_id(&video_id) {
        return None;
    }

    let columns = renderer.get("flexColumns")?.as_array()?;
    let title = columns
        .first()
        .and_then(extract_flex_column_text)
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }

    let artist = columns
        .get(1)
        .and_then(extract_flex_column_artist)
        .unwrap_or_default();

    let candidate_url = format!("https://music.youtube.com/watch?v={video_id}");
    let url = validate_playback_url(&candidate_url, MusicDomain::YouTubeMusic).ok()?;

    Some(SearchTrack {
        title: sanitize_display_text(&title),
        artist: sanitize_display_text(&artist),
        url,
        domain: MusicDomain::YouTubeMusic,
    })
}

fn extract_flex_column_text(col: &Value) -> Option<String> {
    let runs = col
        .get("musicResponsiveListItemFlexColumnRenderer")?
        .get("text")?
        .get("runs")?
        .as_array()?;
    let joined: String = runs
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect();
    if joined.trim().is_empty() {
        None
    } else {
        Some(joined.trim().to_string())
    }
}

fn extract_flex_column_artist(col: &Value) -> Option<String> {
    let runs = col
        .get("musicResponsiveListItemFlexColumnRenderer")?
        .get("text")?
        .get("runs")?
        .as_array()?;
    // Typically runs look like: ["Song", " • ", "Artist Name", " • ", "3:42"]
    for run in runs {
        if let Some(text) = run.get("text").and_then(Value::as_str) {
            let t = text.trim();
            if t.is_empty()
                || t == "•"
                || t == "·"
                || t.eq_ignore_ascii_case("song")
                || t.eq_ignore_ascii_case("video")
                || t.eq_ignore_ascii_case("single")
            {
                continue;
            }
            return Some(t.to_string());
        }
    }
    None
}

fn find_first_string_field(node: &Value, key: &str) -> Option<String> {
    match node {
        Value::Object(map) => {
            if let Some(v) = map.get(key).and_then(Value::as_str) {
                return Some(v.to_string());
            }
            for val in map.values() {
                if let Some(found) = find_first_string_field(val, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for val in arr {
                if let Some(found) = find_first_string_field(val, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

/// Parses YouTube HTML containing `var ytInitialData = {...};`.
#[must_use]
pub fn parse_yt_initial_data_html(html: &str, max_results: usize) -> Vec<SearchTrack> {
    let markers = ["var ytInitialData = ", "window[\"ytInitialData\"] = "];
    for marker in markers {
        if let Some(start) = html.find(marker) {
            let rest = &html[start + marker.len()..];
            if let Some(json_slice) = extract_balanced_json_object(rest) {
                if let Ok(root) = serde_json::from_str::<Value>(json_slice) {
                    let mut out = Vec::new();
                    collect_yt_video_renderers(&root, &mut out, max_results);
                    if !out.is_empty() {
                        return out;
                    }
                }
            }
        }
    }
    Vec::new()
}

fn collect_yt_video_renderers(node: &Value, out: &mut Vec<SearchTrack>, max_results: usize) {
    if out.len() >= max_results {
        return;
    }
    match node {
        Value::Object(map) => {
            if let Some(vr) = map.get("videoRenderer") {
                if let Some(video_id) = vr.get("videoId").and_then(Value::as_str) {
                    if is_valid_youtube_video_id(video_id) {
                        let title = vr
                            .get("title")
                            .and_then(|t| t.get("runs"))
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(|r| r.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let artist = vr
                            .get("ownerText")
                            .and_then(|t| t.get("runs"))
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(|r| r.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let candidate = format!("https://music.youtube.com/watch?v={video_id}");
                        if !title.is_empty() {
                            if let Ok(url) =
                                validate_playback_url(&candidate, MusicDomain::YouTubeMusic)
                            {
                                if !out.iter().any(|existing| existing.url == url) {
                                    out.push(SearchTrack {
                                        title: sanitize_display_text(title),
                                        artist: sanitize_display_text(artist),
                                        url,
                                        domain: MusicDomain::YouTubeMusic,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            for val in map.values() {
                collect_yt_video_renderers(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        Value::Array(arr) => {
            for val in arr {
                collect_yt_video_renderers(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        _ => {}
    }
}

/// Parses SoundCloud `window.__sc_hydration = [...];` JSON from the search HTML.
#[must_use]
pub fn parse_soundcloud_hydration(html: &str, max_results: usize) -> Vec<SearchTrack> {
    let marker = "window.__sc_hydration = ";
    let Some(start) = html.find(marker) else {
        return Vec::new();
    };
    let rest = &html[start + marker.len()..];
    let Some(json_slice) = extract_balanced_json_array(rest) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(json_slice) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_sc_tracks(&root, &mut out, max_results);
    out
}

fn collect_sc_tracks(node: &Value, out: &mut Vec<SearchTrack>, max_results: usize) {
    if out.len() >= max_results {
        return;
    }
    match node {
        Value::Object(map) => {
            let is_track = map
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k == "track");
            if is_track {
                if let (Some(title), Some(permalink)) = (
                    map.get("title").and_then(Value::as_str),
                    map.get("permalink_url").and_then(Value::as_str),
                ) {
                    let artist = map
                        .get("user")
                        .and_then(|u| u.get("username"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Ok(url) = validate_playback_url(permalink, MusicDomain::SoundCloud) {
                        if !out.iter().any(|existing| existing.url == url) {
                            out.push(SearchTrack {
                                title: sanitize_display_text(title),
                                artist: sanitize_display_text(artist),
                                url,
                                domain: MusicDomain::SoundCloud,
                            });
                        }
                    }
                }
            }
            for val in map.values() {
                collect_sc_tracks(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        Value::Array(arr) => {
            for val in arr {
                collect_sc_tracks(val, out, max_results);
                if out.len() >= max_results {
                    return;
                }
            }
        }
        _ => {}
    }
}

/// Fallback parser for SoundCloud SSR HTML `<h2><a href="/artist/track">Title</a></h2>` entries.
#[must_use]
pub fn parse_soundcloud_html_links(html: &str, max_results: usize) -> Vec<SearchTrack> {
    let mut out: Vec<SearchTrack> = Vec::new();
    let mut cursor = html;

    while out.len() < max_results {
        let Some(h2_pos) = cursor.find("<h2><a href=\"/") else {
            break;
        };
        let after_href = &cursor[h2_pos + "<h2><a href=\"".len()..];
        let Some(href_end) = after_href.find('"') else {
            break;
        };
        let path = &after_href[..href_end];
        let after_quote = &after_href[href_end..];
        let Some(tag_close) = after_quote.find('>') else {
            break;
        };
        let after_tag = &after_quote[tag_close + 1..];
        let Some(link_end) = after_tag.find("</a>") else {
            break;
        };
        let raw_title = &after_tag[..link_end];

        let candidate = format!("https://soundcloud.com{path}");
        if let Ok(url) = validate_playback_url(&candidate, MusicDomain::SoundCloud) {
            let title = sanitize_display_text(&decode_basic_html_entities(raw_title));
            if !title.is_empty() && !out.iter().any(|existing| existing.url == url) {
                let artist = path
                    .trim_start_matches('/')
                    .split('/')
                    .next()
                    .unwrap_or_default()
                    .replace('-', " ");
                out.push(SearchTrack {
                    title,
                    artist: sanitize_display_text(&artist),
                    url,
                    domain: MusicDomain::SoundCloud,
                });
            }
        }

        cursor = &after_tag[link_end + 4..];
    }

    out
}

fn decode_basic_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn sanitize_display_text(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .take(160)
        .collect::<String>()
        .trim()
        .to_string()
}

fn extract_balanced_json_object(input: &str) -> Option<&str> {
    extract_balanced_json(input, b'{', b'}')
}

fn extract_balanced_json_array(input: &str) -> Option<&str> {
    extract_balanced_json(input, b'[', b']')
}

fn extract_balanced_json(input: &str, open: u8, close: u8) -> Option<&str> {
    let bytes = input.as_bytes();
    if bytes.first().copied() != Some(open) {
        return None;
    }
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
        } else if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return input.get(..=idx);
            }
        }
    }
    None
}

/// Opens a playback URL in the user's default browser after strict validation.
///
/// # Errors
/// Returns `SearchError::InvalidUrl` if validation fails.
#[cfg(windows)]
pub fn open_validated_url(raw_url: &str, domain: MusicDomain) -> Result<(), SearchError> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let safe_url = validate_playback_url(raw_url, domain)?;
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = safe_url.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: `verb` and `target` are null-terminated UTF-16 strings; `safe_url` is strictly
    // validated as an `https://` URL on an allowlisted music domain.
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
    Ok(())
}

//! Platform-independent UI state machine for the floating music control overlay.

use crate::config::{Config, MusicDomain};
use crate::media::MediaSnapshot;
use crate::search::{sanitize_query, SearchTrack, MAX_QUERY_LEN};

/// Active visual mode of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayMode {
    /// Default HUD: music title bar + 5 control buttons.
    Normal,
    /// Search bar active: user is typing a query under `domain`.
    SearchInput { domain: MusicDomain },
    /// Background HTTP search in progress.
    Searching { domain: MusicDomain },
    /// Search results list displayed; user navigates with Up/Down and plays with Enter.
    SearchResults {
        domain: MusicDomain,
        results: Vec<SearchTrack>,
        selected_index: usize,
    },
    /// Search finished with an error or no matches.
    SearchMessage {
        domain: MusicDomain,
        message: String,
    },
}

/// Interactive button regions in the bottom control row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonId {
    Volume,
    Previous,
    PlayPause,
    Next,
    Search,
}

/// High-level commands emitted by state transitions for the platform layer to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEffect {
    None,
    RunSearch { domain: MusicDomain, query: String },
    PlayTrackAndHide(SearchTrack),
    HideOverlay,
}

/// Complete mutable state of the floating overlay.
#[derive(Debug, Clone)]
pub struct OverlayState {
    pub visible: bool,
    pub mode: OverlayMode,
    pub media: MediaSnapshot,
    pub search_query: String,
    pub hovered_button: Option<ButtonId>,
    pub hovered_list_index: Option<usize>,
    pub search_generation: u64,
}

impl OverlayState {
    /// Creates a new overlay state initialized from `config`.
    #[must_use]
    pub fn new(config: &Config) -> Self {
        Self {
            visible: false,
            mode: OverlayMode::Normal,
            media: MediaSnapshot {
                title: String::new(),
                artist: String::new(),
                is_playing: false,
                source_app: String::new(),
                domain: config.behavior.default_domain,
                volume_percent: 50,
                is_muted: false,
            },
            search_query: String::new(),
            hovered_button: None,
            hovered_list_index: None,
            search_generation: 0,
        }
    }

    /// Returns `true` if the overlay is in any search-related mode.
    #[must_use]
    pub fn is_search_active(&self) -> bool {
        !matches!(self.mode, OverlayMode::Normal)
    }

    /// Returns the domain currently displayed in the bar icon.
    #[must_use]
    pub fn active_domain(&self) -> MusicDomain {
        match &self.mode {
            OverlayMode::Normal => self.media.domain,
            OverlayMode::SearchInput { domain }
            | OverlayMode::Searching { domain }
            | OverlayMode::SearchResults { domain, .. }
            | OverlayMode::SearchMessage { domain, .. } => *domain,
        }
    }

    /// Opens search mode targeting the currently detected media domain.
    pub fn enter_search(&mut self) {
        let domain = self.media.domain;
        self.visible = true;
        self.search_query.clear();
        self.hovered_list_index = None;
        self.mode = OverlayMode::SearchInput { domain };
    }

    /// Exits search mode back to normal and hides the overlay.
    pub fn cancel_search(&mut self) -> UiEffect {
        self.mode = OverlayMode::Normal;
        self.search_query.clear();
        self.hovered_list_index = None;
        self.visible = false;
        self.search_generation = self.search_generation.wrapping_add(1);
        UiEffect::HideOverlay
    }

    /// Appends a typed character to the search query (filtering control chars and enforcing max length).
    pub fn push_search_char(&mut self, ch: char) {
        if !self.is_search_active() || ch.is_control() || ch == '\0' {
            return;
        }
        // If user starts typing again while viewing results or a message, switch back to SearchInput.
        let domain = self.active_domain();
        if !matches!(self.mode, OverlayMode::SearchInput { .. }) {
            self.mode = OverlayMode::SearchInput { domain };
        }
        if self.search_query.chars().count() < MAX_QUERY_LEN {
            self.search_query.push(ch);
        }
    }

    /// Deletes the last character from the search query.
    pub fn pop_search_char(&mut self) {
        if !self.is_search_active() {
            return;
        }
        let domain = self.active_domain();
        if !matches!(self.mode, OverlayMode::SearchInput { .. }) {
            self.mode = OverlayMode::SearchInput { domain };
        }
        self.search_query.pop();
    }

    /// Moves selection up in `SearchResults`.
    pub fn select_prev_result(&mut self) {
        if let OverlayMode::SearchResults {
            results,
            selected_index,
            ..
        } = &mut self.mode
        {
            if !results.is_empty() {
                if *selected_index == 0 {
                    *selected_index = results.len() - 1;
                } else {
                    *selected_index -= 1;
                }
            }
        }
    }

    /// Moves selection down in `SearchResults`.
    pub fn select_next_result(&mut self) {
        if let OverlayMode::SearchResults {
            results,
            selected_index,
            ..
        } = &mut self.mode
        {
            if !results.is_empty() {
                *selected_index = (*selected_index + 1) % results.len();
            }
        }
    }

    /// Handles `<Enter>` in search modes:
    /// - In `SearchInput` / `SearchMessage`: submits the sanitized query for search.
    /// - In `SearchResults`: selects the highlighted track, resets search, and hides the overlay.
    pub fn submit_enter(&mut self) -> UiEffect {
        match &self.mode {
            OverlayMode::SearchInput { domain } | OverlayMode::SearchMessage { domain, .. } => {
                let domain = *domain;
                if let Some(clean_query) = sanitize_query(&self.search_query) {
                    self.search_generation = self.search_generation.wrapping_add(1);
                    self.mode = OverlayMode::Searching { domain };
                    UiEffect::RunSearch {
                        domain,
                        query: clean_query,
                    }
                } else {
                    UiEffect::None
                }
            }
            OverlayMode::SearchResults {
                results,
                selected_index,
                ..
            } => {
                if let Some(track) = results.get(*selected_index).cloned() {
                    self.mode = OverlayMode::Normal;
                    self.search_query.clear();
                    self.hovered_list_index = None;
                    self.visible = false;
                    UiEffect::PlayTrackAndHide(track)
                } else {
                    UiEffect::None
                }
            }
            OverlayMode::Normal | OverlayMode::Searching { .. } => UiEffect::None,
        }
    }

    /// Applies completed async search results if the generation matches the latest request.
    pub fn apply_search_results(
        &mut self,
        generation: u64,
        domain: MusicDomain,
        result: Result<Vec<SearchTrack>, String>,
    ) {
        if generation != self.search_generation || !self.is_search_active() {
            return;
        }
        match result {
            Ok(tracks) if !tracks.is_empty() => {
                self.mode = OverlayMode::SearchResults {
                    domain,
                    results: tracks,
                    selected_index: 0,
                };
            }
            Ok(_) => {
                self.mode = OverlayMode::SearchMessage {
                    domain,
                    message: "No matching tracks found".to_string(),
                };
            }
            Err(err) => {
                self.mode = OverlayMode::SearchMessage {
                    domain,
                    message: format!("Search failed: {err}"),
                };
            }
        }
    }

    /// Returns how many list rows are currently visible (0 in `Normal`/`SearchInput`, 1 for status, N for results).
    #[must_use]
    pub fn visible_list_rows(&self) -> usize {
        match &self.mode {
            OverlayMode::Normal | OverlayMode::SearchInput { .. } => 0,
            OverlayMode::Searching { .. } | OverlayMode::SearchMessage { .. } => 1,
            OverlayMode::SearchResults { results, .. } => results.len(),
        }
    }
}

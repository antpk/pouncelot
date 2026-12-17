//! App list data for the overlay apps list on GameStream feeds (stories 5.2, 5.5).
//!
//! The capture thread fetches the host's app list once per feed start
//! (`NetworkFeed::start` already calls `/applist` for selection), filters and
//! orders it per the config `apps` list, and pushes it to the window via
//! [`crate::WindowCommand::SetAppList`]. This module holds the window-side
//! state and the pure filter/order logic so both the capture thread and the
//! unit tests share one implementation.
//!
//! No I/O happens here: selecting an app only records the intent — the actual
//! `/cancel` + `/launch` + session restart runs on the capture thread
//! (INV-1: nothing blocking on the winit event-loop thread).

/// One host application as shown in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMenuItem {
    /// Sunshine app id (used by the capture thread for `/cancel`).
    pub app_id: u32,
    /// Display title shown in the menu and matched against config `apps`.
    pub title: String,
}

/// Window-side app list of the active feed.
///
/// `feed_active` is set true only by `set_list(true, ...)` — the capture
/// thread publishes that exclusively for GameStream feeds — so the apps list
/// can never open over a V4L2/mock feed (story 5.2 AC). Whether the list is
/// currently shown lives in [`crate::feed_menu::ListMenu`], shared with the
/// feeds list.
#[derive(Debug, Default)]
pub struct AppMenuState {
    /// Whether the active feed is a GameStream feed with a cached app list.
    pub feed_active: bool,
    /// Filtered/ordered app list, already ordered for display.
    pub apps: Vec<AppMenuItem>,
    /// Title of the app currently being streamed, if known.
    pub current: Option<String>,
}

impl AppMenuState {
    /// Apply a `SetAppList` update from the capture thread. `active == false`
    /// (non-GameStream feed, feed error) clears the list.
    pub fn set_list(&mut self, active: bool, apps: Vec<AppMenuItem>, current: Option<String>) {
        self.feed_active = active;
        self.apps = if active { apps } else { Vec::new() };
        self.current = if active { current } else { None };
    }
}

/// Apply the config `apps` filter/order to a fetched host app list.
///
/// - `filter` non-empty: keep only the named apps, in filter order. Matching
///   is case-insensitive on the title. Names the host does not have are
///   returned in `skipped` so the caller can log them (R6-03).
/// - `filter` empty: return the host list in fetched order (R6-02).
pub fn filter_and_order(host_apps: &[AppMenuItem], filter: &[String]) -> (Vec<AppMenuItem>, Vec<String>) {
    if filter.is_empty() {
        return (host_apps.to_vec(), Vec::new());
    }
    let mut kept = Vec::with_capacity(filter.len());
    let mut skipped = Vec::new();
    for name in filter {
        let needle = name.trim();
        match host_apps.iter().find(|a| a.title.eq_ignore_ascii_case(needle)) {
            Some(app) => kept.push(app.clone()),
            None => skipped.push(name.clone()),
        }
    }
    (kept, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: u32, title: &str) -> AppMenuItem {
        AppMenuItem { app_id: id, title: title.to_string() }
    }

    fn titles(apps: &[AppMenuItem]) -> Vec<&str> {
        apps.iter().map(|a| a.title.as_str()).collect()
    }

    // R6-01: given filter -> filtered + ordered.
    #[test]
    fn filter_orders_by_filter_list() {
        let host = vec![app(1, "Steam"), app(2, "Desktop"), app(3, "Big Picture")];
        let filter: Vec<String> = ["Big Picture", "Steam"].iter().map(|s| s.to_string()).collect();
        let (kept, skipped) = filter_and_order(&host, &filter);
        assert_eq!(titles(&kept), vec!["Big Picture", "Steam"]);
        assert!(skipped.is_empty());
    }

    // R6-01: matching is case-insensitive.
    #[test]
    fn filter_matching_is_case_insensitive() {
        let host = vec![app(1, "Steam")];
        let filter: Vec<String> = ["steam"].iter().map(|s| s.to_string()).collect();
        let (kept, skipped) = filter_and_order(&host, &filter);
        assert_eq!(titles(&kept), vec!["Steam"]);
        assert!(skipped.is_empty());
    }

    // R6-02: empty filter -> all in fetched order.
    #[test]
    fn empty_filter_keeps_fetched_order() {
        let host = vec![app(1, "Zelda"), app(2, "Mario"), app(3, "Doom")];
        let (kept, skipped) = filter_and_order(&host, &[]);
        assert_eq!(titles(&kept), vec!["Zelda", "Mario", "Doom"]);
        assert!(skipped.is_empty());
    }

    // R6-03: unknown names skipped, reported for logging.
    #[test]
    fn unknown_names_skipped_and_reported() {
        let host = vec![app(1, "Steam"), app(2, "Desktop")];
        let filter: Vec<String> = ["Desktop", "Zz", "Nope"].iter().map(|s| s.to_string()).collect();
        let (kept, skipped) = filter_and_order(&host, &filter);
        assert_eq!(titles(&kept), vec!["Desktop"]);
        assert_eq!(skipped, vec!["Zz".to_string(), "Nope".to_string()]);
    }

    // Losing the feed (set_list(false, ...)) clears the list.
    #[test]
    fn set_list_inactive_clears() {
        let mut menu = AppMenuState::default();
        menu.set_list(true, vec![app(1, "Steam")], Some("Steam".into()));
        assert!(menu.feed_active);
        menu.set_list(false, vec![app(1, "Steam")], Some("Steam".into()));
        assert!(!menu.feed_active && menu.apps.is_empty() && menu.current.is_none());
    }

    #[test]
    fn set_list_active_records_the_current_app() {
        let mut menu = AppMenuState::default();
        menu.set_list(true, vec![app(1, "Steam"), app(2, "Desktop")], Some("Desktop".into()));
        assert!(menu.feed_active);
        assert_eq!(menu.current.as_deref(), Some("Desktop"));
    }
}

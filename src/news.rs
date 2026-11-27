use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slint::ComponentHandle;

use crate::{GephWindow, l10n, manager, user};
use crate::window::window_sync::sync_news_to_ui;

/// Timestamped maintenance note (2026-11-23): owns the current news locale and
/// lets UI language changes request an immediate refresh without exposing task internals.
#[derive(Clone)]
pub struct NewsSync {
    language: Arc<RwLock<String>>,
    refresh_signal: Arc<tokio::sync::Notify>,
}

impl NewsSync {
    pub fn set_language(&self, language: &str) {
        if let Ok(mut current) = self.language.write() {
            *current = language.to_string();
        }
        self.refresh_signal.notify_one();
    }
}

/// Timestamped maintenance note (2026-11-23): initialize the cached list and
/// launch immediate plus 6-hour refreshes, keeping orchestration in this module.
pub fn start_news_sync(window: &GephWindow) -> NewsSync {
    let cached = load_news().unwrap_or_else(|err| {
        eprintln!("[News] cache load failed: {err:#}"); Vec::new()
    });
    sync_news_to_ui(window, &cached);

    let language = user::load_user_prefs("language").unwrap_or_else(|| {
        let locale = sys_locale::get_locale().unwrap_or_else(|| "en".to_string());
        l10n::sys_locale_mapping(&locale).to_string()
    });
    let sync = NewsSync {
        language: Arc::new(RwLock::new(language)),
        refresh_signal: Arc::new(tokio::sync::Notify::new()),
    };
    let loop_language = Arc::clone(&sync.language);
    let loop_signal = Arc::clone(&sync.refresh_signal);
    let weak_window = window.as_weak();
    geph5_rt::spawn(async move {
        loop {
            let current = loop_language.read().map(|value| value.clone()).unwrap_or_else(|_| "en".into());
            refresh_news(current, weak_window.clone()).await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6 * 60 * 60)) => {},
                _ = loop_signal.notified() => {},
            }
        }
    }).detach();
    sync
}

/// Timestamped maintenance note (2026-11-23): fetch, persist changed full queues,
/// then dispatch the Slint model update on the UI event loop.
async fn refresh_news(language: String, weak_window: slint::Weak<GephWindow>) {
    match manager::fetch_news(language).await {
        Ok(raw) => match parse_news(&raw) {
            Ok(items) => match save_news_if_changed(&items) {
                Ok(true) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = weak_window.upgrade() {
                            sync_news_to_ui(&window, &items);
                        }
                    });
                }
                Ok(false) => {}
                Err(err) => eprintln!("[News] cache write failed: {err:#}"),
            },
            Err(err) => eprintln!("[News] response conversion failed: {err:#}"),
        },
        Err(err) => eprintln!("[News] fetch failed: {err:#}"),
    }
}

/// Timestamped maintenance note (2026-11-22): persisted news deliberately mirrors
/// daemon raw fields so presentation rules can evolve without losing source data.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct NewsItem {
    pub title: String,
    pub contents: String,
    pub date_unix: i64,
    pub important: bool,
}

/// Timestamped maintenance note (2026-11-22): display values are derived on read
/// and are never written back into geph_news.json.
#[derive(Clone, Debug)]
pub struct NewsDisplayItem {
    pub title: String,
    pub contents_text: String,
    pub date: String,
    pub important: bool,
}

fn news_path() -> Result<PathBuf> {
    let dirs = ProjectDirs::from("", "", "Geph")
        .context("Cannot determine Geph config directory")?;
    std::fs::create_dir_all(dirs.config_dir())?;
    Ok(dirs.config_dir().join("geph_news.json"))
}

/// Timestamped maintenance note (2026-11-22): accept the RPC array directly and
/// parse it into stable raw structs before comparing, avoiding JSON formatting noise.
pub fn parse_news(raw: &Value) -> Result<Vec<NewsItem>> {
    serde_json::from_value(raw.clone()).context("Invalid Geph news response")
}

pub fn load_news() -> Result<Vec<NewsItem>> {
    let path = news_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(path)?;
    serde_json::from_str(&content).context("Invalid geph_news.json")
}

/// Timestamped maintenance note (2026-11-22): write the entire raw array only
/// when parsed news differs; an identical response leaves the cache untouched.
pub fn save_news_if_changed(news: &[NewsItem]) -> Result<bool> {
    let old = load_news()?;
    if old == news {
        return Ok(false);
    }
    let path = news_path()?;
    std::fs::write(path, serde_json::to_string_pretty(news)?)?;
    Ok(true)
}

/// Timestamped maintenance note (2026-11-22): use the same Local timezone and
/// YYYY-MM-DD format as Plus Expire in ui_states.rs.
pub fn to_display_items(news: &[NewsItem]) -> Vec<NewsDisplayItem> {
    news.iter().map(|item| {
        let date = DateTime::from_timestamp(item.date_unix, 0)
            .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "N/A".to_string());
        NewsDisplayItem {
            title: strip_emoji(&item.title),
            contents_text: html_to_text(&item.contents),
            date,
            important: item.important,
        }
    }).collect()
}

/// Timestamped maintenance note (2026-11-23): remove common emoji code points
/// from UI titles only; persisted raw titles remain intact in geph_news.json.
fn strip_emoji(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            !matches!(
                *ch as u32,
                0x1F000..=0x1FAFF
                    | 0x2600..=0x27BF
                    | 0xFE0F
                    | 0x200D
            )
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Timestamped maintenance note (2026-11-22): this diagnostic conversion strips
/// markup while preserving readable text and anchor URLs; UI link activation is a later step.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&decode_entities(&rest[..open]));
        let Some(close) = rest[open..].find('>') else {
            out.push_str(&decode_entities(&rest[open..]));
            return out.trim().to_string();
        };
        let tag = rest[open + 1..open + close].trim();
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("img") {
            // Images are intentionally omitted.
        } else if lower.starts_with("br") || lower.starts_with("/p") || lower.starts_with("/div") {
            out.push('\n');
        } else if lower.starts_with("a ") || lower.starts_with("a\t") {
            if let Some(href) = extract_href(tag) {
                out.push_str(" (");
                out.push_str(&href);
                out.push(')');
            }
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(&decode_entities(rest));
    out.trim().to_string()
}

fn extract_href(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let start = lower.find("href=")? + 5;
    let value = tag[start..].trim_start();
    let quote = value.chars().next()?;
    if quote == '\'' || quote == '"' {
        let end = value[1..].find(quote)? + 1;
        Some(value[1..end].to_string())
    } else {
        Some(value.split_whitespace().next()?.trim_end_matches('>').to_string())
    }
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">")
        .replace("&quot;", "\"").replace("&#39;", "'")
        .replace("&amp;", "&")
}


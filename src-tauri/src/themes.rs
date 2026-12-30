//! Themes: which one is on, light or dark, and the user's own. The colours themselves are
//! worked out in the UI (src/lib/themes.ts, with the built-in themes); this keeps the choices,
//! and the window's own background for the moment before a page has painted.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::error::{AppError, Result};
use crate::state::AppState;
use crate::{db, items};

const KEY_THEME: &str = "theme";
const KEY_APPEARANCE: &str = "appearance";
/// The background last painted, for the next start.
const KEY_WINDOW_BACKGROUND: &str = "window_background";
/// The user's own, one setting each (items.rs), so two PCs' themes merge.
const THEME_PREFIX: &str = "theme:";
const EVENT_CHANGED: &str = "themes-changed";

const DEFAULT_THEME: &str = "charcoal";
/// Charcoal's (src/app.css).
#[cfg(desktop)]
const DEFAULT_BACKGROUND: (u8, u8, u8) = (38, 38, 42);

/// One look (dark or light): two colours, and any others set by hand, by role.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Look {
    canvas: String,
    accent: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    colors: BTreeMap<String, String>,
}

/// A theme as stored (the id is in the key).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTheme {
    name: String,
    dark: Look,
    light: Look,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    /// Empty for a new one.
    #[serde(default)]
    id: String,
    #[serde(flatten)]
    theme: StoredTheme,
}

#[derive(Debug, Serialize)]
pub struct ThemeSettings {
    theme: String,
    /// "system", "light" or "dark".
    appearance: String,
    custom: Vec<Theme>,
}

fn rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some((byte(0)?, byte(2)?, byte(4)?))
}

/// Colours reach the page's styles, so nothing but `#rrggbb` gets in, whether it was typed,
/// imported or synced.
fn valid(t: &StoredTheme) -> bool {
    [&t.dark, &t.light].into_iter().all(|l| [&l.canvas, &l.accent].into_iter().chain(l.colors.values()).all(|c| rgb(c).is_some()))
}

fn usable_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn load(c: &rusqlite::Connection) -> Result<Vec<Theme>> {
    let mut themes: Vec<Theme> = items::load::<StoredTheme>(c, THEME_PREFIX)?.into_iter().filter(|(id, t)| usable_id(id) && !t.name.trim().is_empty() && valid(t)).map(|(id, theme)| Theme { id, theme }).collect();
    themes.sort_by_key(|t| t.theme.name.to_lowercase());
    Ok(themes)
}

/// Saves a theme under its id, or a new one when it has none (or an unusable one). Returns the id.
fn save(c: &rusqlite::Connection, theme: Theme) -> Result<String> {
    let Theme { id, theme: mut t } = theme;
    t.name = t.name.trim().chars().take(40).collect();
    if t.name.is_empty() {
        return Err(AppError::Other("Give the theme a name.".into()));
    }
    if !valid(&t) {
        return Err(AppError::Other("A theme's colours look like #26262a.".into()));
    }
    let id = if usable_id(&id) { id } else { crate::calendar::uuid_like() };
    let key = format!("theme:{id}");
    db::set_setting(c, &key, &serde_json::to_string(&t)?)?;
    Ok(id)
}

/// Deletes a theme. If it was on, the default takes over.
fn delete(c: &rusqlite::Connection, id: &str) -> Result<()> {
    let key = format!("theme:{id}");
    db::delete_setting(c, &key)?;
    if db::get_setting(c, KEY_THEME)?.as_deref() == Some(id) {
        db::delete_setting(c, KEY_THEME)?;
    }
    Ok(())
}

fn settings(c: &rusqlite::Connection) -> Result<ThemeSettings> {
    Ok(ThemeSettings {
        theme: db::get_setting(c, KEY_THEME)?.unwrap_or_else(|| DEFAULT_THEME.into()),
        // Dark unless chosen: PeetMail always was, and an update shouldn't turn it white.
        appearance: db::get_setting(c, KEY_APPEARANCE)?.filter(|a| a == "light" || a == "system").unwrap_or_else(|| "dark".into()),
        custom: load(c)?,
    })
}

/// Tells every window (mail and chat) to show the new choice.
fn changed(app: &AppHandle) {
    let _ = app.emit(EVENT_CHANGED, ());
}

#[tauri::command]
pub fn get_themes(state: State<'_, AppState>) -> Result<ThemeSettings> {
    state.db.with(|c| settings(c))
}

/// Saves only what's given: the other choice may have just changed in another window or on
/// another PC, and writing back the caller's copy would undo that (and sync it).
fn choose(c: &rusqlite::Connection, theme: Option<&str>, appearance: Option<&str>) -> Result<()> {
    if let Some(t) = theme {
        db::set_setting(c, KEY_THEME, t)?;
    }
    if let Some(a) = appearance {
        db::set_setting(c, KEY_APPEARANCE, match a { "light" => "light", "system" => "system", _ => "dark" })?;
    }
    Ok(())
}

#[tauri::command]
pub fn set_theme(app: AppHandle, state: State<'_, AppState>, theme: Option<String>, appearance: Option<String>) -> Result<()> {
    state.db.with(|c| choose(c, theme.as_deref(), appearance.as_deref()))?;
    changed(&app);
    Ok(())
}

#[tauri::command]
pub fn save_theme(app: AppHandle, state: State<'_, AppState>, theme: Theme) -> Result<String> {
    let id = state.db.with(|c| save(c, theme))?;
    changed(&app);
    Ok(id)
}

#[tauri::command]
pub fn delete_theme(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<()> {
    state.db.with(|c| delete(c, &id))?;
    changed(&app);
    Ok(())
}

/// The page has painted `background`: the window itself takes it too (what shows while it's
/// resized, and before the page is up at the next start). On a phone, the status bar's icons
/// turn dark on a light theme. `keep`: false while a theme is only being tried (the editor's
/// preview), so the next start doesn't open in it.
#[tauri::command]
pub async fn paint_window(window: tauri::WebviewWindow, state: State<'_, AppState>, background: String, dark: bool, keep: bool) -> Result<()> {
    let Some((r, g, b)) = rgb(&background) else { return Err(AppError::Other("not a colour".into())) };
    if keep {
        state.db.with(|c| db::set_setting(c, KEY_WINDOW_BACKGROUND, &background))?;
    }
    #[cfg(desktop)]
    {
        let _ = dark;
        window.set_background_color(Some(tauri::window::Color(r, g, b, 255))).map_err(|e| AppError::Other(e.to_string()))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (window, r, g, b);
        crate::android::set_bar_icons(!dark).await
    }
}

/// The colour to make a window with.
#[cfg(desktop)]
pub fn window_background(state: &AppState) -> tauri::window::Color {
    let saved = state.db.with(|c| db::get_setting(c, KEY_WINDOW_BACKGROUND)).ok().flatten();
    let (r, g, b) = saved.as_deref().and_then(rgb).unwrap_or(DEFAULT_BACKGROUND);
    tauri::window::Color(r, g, b, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(canvas: &str) -> Look {
        Look { canvas: canvas.into(), accent: "#9ca3ff".into(), colors: BTreeMap::new() }
    }

    fn theme(id: &str, name: &str) -> Theme {
        Theme { id: id.into(), theme: StoredTheme { name: name.into(), dark: look("#26262a"), light: look("#ffffff") } }
    }

    #[test]
    fn starts_dark_in_charcoal_with_no_themes_of_your_own() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let s = db.with(|c| settings(c)).unwrap();
        assert_eq!((s.theme.as_str(), s.appearance.as_str(), s.custom.len()), ("charcoal", "dark", 0));
    }

    #[test]
    fn a_saved_theme_keeps_its_id_and_syncs_on_its_own() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let id = save(c, theme("", "  Zebra "))?;
            assert!(!id.is_empty());
            save(c, theme("", "apple"))?;
            assert_eq!(load(c)?.iter().map(|t| t.theme.name.clone()).collect::<Vec<_>>(), ["apple", "Zebra"]);
            assert_eq!(save(c, theme(&id, "Stripes"))?, id, "an edit is the same theme");
            assert_eq!(load(c)?.len(), 2);
            assert_eq!(crate::sync::scope(&format!("theme:{id}")), Some(crate::sync::Scope::Synced));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn choosing_a_theme_leaves_light_or_dark_alone_and_the_other_way_round() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            choose(c, None, Some("light"))?;
            choose(c, Some("moss"), None)?;
            let s = settings(c)?;
            assert_eq!((s.theme.as_str(), s.appearance.as_str()), ("moss", "light"));
            choose(c, None, Some("system"))?;
            assert_eq!(settings(c)?.theme, "moss");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn deleting_the_theme_in_use_goes_back_to_the_default() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            let id = save(c, theme("", "Mine"))?;
            let other = save(c, theme("", "Other"))?;
            db::set_setting(c, KEY_THEME, &id)?;
            delete(c, &other)?;
            assert_eq!(settings(c)?.theme, id);
            delete(c, &id)?;
            assert_eq!(settings(c)?.theme, "charcoal");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn only_colours_and_named_themes_get_in() {
        let db = crate::db::Db::open_in_memory().unwrap();
        db.with(|c| {
            assert!(save(c, theme("", " ")).is_err());
            for bad in ["red", "#fff", "#26262a; background: url(x)", "#ééé", "26262a"] {
                let mut t = theme("", "Bad");
                t.theme.light.colors.insert("text".into(), bad.into());
                assert!(save(c, t).is_err(), "{bad}");
            }
            // One another PC sent (settings sync writes it as it is) is left out.
            let mut t = theme("", "Bad").theme;
            t.dark.canvas = "red".into();
            db::write_setting_unsynced(c, "theme:x", &serde_json::to_string(&t)?)?;
            // So is one with no name, or an id this app wouldn't make.
            let good = serde_json::to_string(&theme("", "Good").theme)?;
            db::write_setting_unsynced(c, "theme:y", &good.replace("Good", " "))?;
            db::write_setting_unsynced(c, "theme:a\"b", &good)?;
            assert!(load(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }
}

//! Persistent GUI user preferences (UI zoom, poll cadence, sidebar width, active tab).

use super::helpers::clamp_ui_zoom;
use super::state::{Tab, POLL_INTERVAL_OPTIONS_MS, UI_ZOOM_DEFAULT};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Persisted GUI preferences stored under `$XDG_CONFIG_HOME/zensmu/gui.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuiPrefs {
    #[serde(default = "default_zoom")]
    pub ui_zoom: f32,
    #[serde(default = "default_poll_ms")]
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub sidebar_width: Option<f32>,
    #[serde(default)]
    pub active_tab: Tab,
}

fn default_zoom() -> f32 {
    UI_ZOOM_DEFAULT
}

fn default_poll_ms() -> u64 {
    500
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            ui_zoom: default_zoom(),
            poll_interval_ms: default_poll_ms(),
            sidebar_width: None,
            active_tab: Tab::Monitor,
        }
    }
}

impl GuiPrefs {
    /// Sanitize loaded preference fields against safe UI bounds.
    pub fn sanitized(mut self) -> Self {
        self.ui_zoom = if self.ui_zoom.is_finite() {
            clamp_ui_zoom(self.ui_zoom)
        } else {
            UI_ZOOM_DEFAULT
        };
        if !POLL_INTERVAL_OPTIONS_MS.contains(&self.poll_interval_ms) {
            self.poll_interval_ms = default_poll_ms();
        }
        self.sidebar_width = self
            .sidebar_width
            .filter(|w| w.is_finite())
            .map(|w| w.clamp(176.0, 340.0));
        self
    }

    /// Default per-user configuration file path (`~/.config/zensmu/gui.toml`).
    pub fn default_path() -> Option<PathBuf> {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("zensmu").join("gui.toml"));
            }
        }
        env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|h| {
                PathBuf::from(h)
                    .join(".config")
                    .join("zensmu")
                    .join("gui.toml")
            })
    }

    /// Load preferences from `path`, falling back silently to defaults on missing/corrupt files.
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str::<Self>(&raw)
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    /// Load preferences from the default user config path.
    pub fn load_default() -> Self {
        Self::default_path()
            .as_deref()
            .map(Self::load_from)
            .unwrap_or_default()
    }

    /// Save preferences atomically to `path` (creating parent directories as needed).
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let clean = self.clone().sanitized();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }
        let body = toml::to_string_pretty(&clean)
            .map_err(|e| format!("failed to serialize GUI prefs: {e}"))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, body).map_err(|e| format!("failed to write '{}': {e}", tmp.display()))?;
        fs::rename(&tmp, path)
            .map_err(|e| format!("failed to persist '{}': {e}", path.display()))?;
        Ok(())
    }
}

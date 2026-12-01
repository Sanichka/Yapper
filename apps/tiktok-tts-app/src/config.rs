//! On-disk configuration and path resolution.

use std::fs;
use std::path::{Path, PathBuf};

pub use kittentts_rs::text::{
    sanitize_like_milestones, LikeAlertMode, TtsSettings, DEFAULT_LIKE_ALERT_TEMPLATE,
    DEFAULT_LIKE_EVERY_STEP, DEFAULT_LIKE_MILESTONES, MIN_LIKE_EVERY_STEP,
};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 8787;
pub const MODEL_DIR_NAME: &str = "kitten-tts-mini-0.8";

fn default_volume() -> f32 {
    1.0
}

fn default_lan_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedConfig {
    pub username: String,
    pub auto_connect: bool,
    #[serde(default = "default_lan_enabled")]
    pub lan_enabled: bool,
    pub settings: TtsSettings,
    /// Optional directory containing the KittenTTS ONNX model.
    pub model_dir: Option<String>,
    pub server_port: u16,
    pub queue_capacity: usize,
    #[serde(default = "default_volume")]
    pub volume: f32,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            username: String::new(),
            auto_connect: false,
            lan_enabled: default_lan_enabled(),
            settings: TtsSettings::default(),
            model_dir: None,
            server_port: DEFAULT_PORT,
            queue_capacity: kittentts_rs::MAX_QUEUE_SIZE,
            volume: default_volume(),
        }
    }
}

impl PersistedConfig {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                Ok(mut config) => {
                    let vol = if (config.settings.volume - 1.0).abs() > f32::EPSILON {
                        config.settings.volume
                    } else {
                        config.volume
                    };
                    let clamped = if vol.is_finite() {
                        vol.clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    config.volume = clamped;
                    config.settings.volume = clamped;
                    config.settings.like_milestones =
                        sanitize_like_milestones(config.settings.like_milestones);
                    config.settings.like_every_step =
                        config.settings.like_every_step.max(MIN_LIKE_EVERY_STEP);
                    if config.settings.like_alert_template.trim().is_empty() {
                        config.settings.like_alert_template =
                            DEFAULT_LIKE_ALERT_TEMPLATE.to_string();
                    }
                    config
                }
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "config is invalid; using defaults"
                    );
                    Self::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not read config");
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("{}: {e}", tmp.display()))?;
        if fs::rename(&tmp, path).is_err() {
            // Windows refuses to rename over an existing file.
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    }
}

/// `%LOCALAPPDATA%\Yapper` / `%APPDATA%\Yapper`, `~/Library/Application Support/Yapper`, or
/// `~/.local/share/yapper`.
pub fn default_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("YAPPER_DATA_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let roaming = PathBuf::from(appdata).join("Yapper");
            if roaming.join("config.json").is_file() {
                return roaming;
            }
        }
        if let Some(local) = dirs::data_local_dir() {
            return local.join("Yapper");
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("Yapper");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(local) = dirs::data_local_dir() {
            return local.join("Yapper");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Yapper");
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(local) = dirs::data_local_dir() {
            return local.join("yapper");
        }
        if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(data).join("yapper");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("yapper");
        }
    }
    PathBuf::from(".").join("yapper-data")
}

/// Returns `%LOCALAPPDATA%\Yapper\models` (or platform equivalent via `dirs::data_local_dir()`).
pub fn local_models_dir() -> PathBuf {
    if let Some(local) = dirs::data_local_dir() {
        return local.join("Yapper").join("models");
    }
    default_data_dir().join("models")
}

/// Returns all candidate `models` root directories (bundled next to exe, `%LOCALAPPDATA%\Yapper\models`,
/// config dir, working directory, and workspace).
pub fn candidate_models_roots(config_path: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(parent) = config_path.parent() {
        roots.push(parent.join("models"));
    }
    if let Some(local) = dirs::data_local_dir() {
        let local_models = local.join("Yapper").join("models");
        if !roots.contains(&local_models) {
            roots.push(local_models);
        }
    }
    if let Some(roaming) = dirs::data_dir() {
        let roaming_models = roaming.join("Yapper").join("models");
        if !roots.contains(&roaming_models) {
            roots.push(roaming_models);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join("models"),
                dir.join("resources").join("models"),
                dir.join("..").join("Resources").join("models"),
            ] {
                if !roots.contains(&candidate) {
                    roots.push(candidate);
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_models = cwd.join("models");
        if !roots.contains(&cwd_models) {
            roots.push(cwd_models);
        }
    }
    let workspace_models = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("models");
    if !roots.contains(&workspace_models) {
        roots.push(workspace_models);
    }
    roots
}

pub fn default_config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("YAPPER_CONFIG") {
        return PathBuf::from(path);
    }
    default_data_dir().join("config.json")
}

/// Optional dev override directory for the web UI (`YAPPER_UI_DIR`).
/// In release/normal builds, `server.rs` serves the embedded UI directly from memory.
pub fn override_ui_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("YAPPER_UI_DIR") {
        let dir = PathBuf::from(dir);
        if dir.join("index.html").is_file() {
            return Some(dir);
        }
    }
    None
}

/// Finds the model directory: explicit override, env var, saved config, bundled
/// resources next to `current_exe()`, `%LOCALAPPDATA%\Yapper\models`, then
/// conventional `models/` folders.
pub fn resolve_model_dir(config_path: &Path, configured: Option<&str>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("YAPPER_MODEL_DIR") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(path) = configured.filter(|p| !p.trim().is_empty()) {
        candidates.push(PathBuf::from(path));
    }

    let model_ids = [
        MODEL_DIR_NAME,
        "kitten-tts-micro-0.8",
        "kitten-tts-nano-0.8",
    ];
    for root in candidate_models_roots(config_path) {
        for id in model_ids {
            candidates.push(root.join(id));
        }
        candidates.push(root);
    }

    for dir in &candidates {
        if dir.is_dir() && contains_onnx(dir) {
            return Some(dir.clone());
        }
    }
    None
}

pub fn contains_onnx(dir: &Path) -> bool {
    let has_voices = dir.join("voices.npz").is_file();
    let has_onnx = fs::read_dir(dir)
        .map(|entries| {
            entries.filter_map(|e| e.ok()).any(|e| {
                e.path()
                    .extension()
                    .map(|ext| ext.eq_ignore_ascii_case("onnx"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    has_voices && has_onnx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrips() {
        let dir = std::env::temp_dir().join(format!("yapper-config-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut config = PersistedConfig::default();
        config.username = "creator".into();
        config.settings.voice = "Luna".into();
        config.save(&path).unwrap();
        let loaded = PersistedConfig::load(&path);
        assert_eq!(loaded.username, "creator");
        assert_eq!(loaded.settings.voice, "Luna");
        assert_eq!(loaded.settings.language, "auto");
        assert!(loaded.lan_enabled);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_config_without_language_loads_with_defaults() {
        let raw = r#"{
          "username": "creator",
          "autoConnect": false,
          "serverPort": 8787,
          "queueCapacity": 15,
          "modelDir": null,
          "settings": {
            "voice": "Bella",
            "speed": 1.0,
            "template": "{user} says: {text}",
            "giftTemplate": "{user} sent {count} {gift}",
            "readGifts": true,
            "minGiftDiamonds": 1,
            "maxLen": 150,
            "cooldownSecs": 3,
            "transliterate": true,
            "blacklist": []
          }
        }"#;
        let config: PersistedConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(config.settings.language, "auto");
        assert!(config.lan_enabled);
        assert!((config.settings.volume - 1.0).abs() < f32::EPSILON);
        assert!((config.volume - 1.0).abs() < f32::EPSILON);
        assert!(!config.settings.chat_only_followers);
        assert!(!config.settings.chat_only_subscribers);
        assert!(!config.settings.like_alerts_enabled);
        assert_eq!(config.settings.like_alert_mode, LikeAlertMode::Milestones);
        assert_eq!(
            config.settings.like_milestones,
            DEFAULT_LIKE_MILESTONES.to_vec()
        );
        assert_eq!(config.settings.like_every_step, DEFAULT_LIKE_EVERY_STEP);
        assert_eq!(
            config.settings.like_alert_template,
            DEFAULT_LIKE_ALERT_TEMPLATE
        );
    }

    #[test]
    fn load_sanitizes_like_alert_settings() {
        let dir = std::env::temp_dir().join(format!(
            "yapper-config-sanitize-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let raw = r#"{
          "username": "creator",
          "settings": {
            "chatOnlyFollowers": true,
            "chatOnlySubscribers": false,
            "likeAlertsEnabled": true,
            "likeAlertMode": "every",
            "likeMilestones": [2000, 0, 500, 2000, 1000, 0],
            "likeEveryStep": 3,
            "likeAlertTemplate": "   "
          }
        }"#;
        fs::write(&path, raw).unwrap();
        let loaded = PersistedConfig::load(&path);
        assert!(loaded.settings.chat_only_followers);
        assert!(!loaded.settings.chat_only_subscribers);
        assert!(loaded.settings.like_alerts_enabled);
        assert_eq!(loaded.settings.like_alert_mode, LikeAlertMode::Every);
        assert_eq!(loaded.settings.like_milestones, vec![500, 1000, 2000]);
        assert_eq!(loaded.settings.like_every_step, MIN_LIKE_EVERY_STEP);
        assert_eq!(
            loaded.settings.like_alert_template,
            DEFAULT_LIKE_ALERT_TEMPLATE
        );
        let _ = fs::remove_dir_all(dir);
    }
}

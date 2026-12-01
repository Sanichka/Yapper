//! Application core: connection lifecycle, filtering, queue and synthesis.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use kittentts_rs::language;
use kittentts_rs::queue::QueueSnapshot;
use kittentts_rs::text::{
    sanitize_like_milestones, FilterReason, LikeAlertMode, TextPipeline, TtsSettings,
    DEFAULT_LIKE_ALERT_TEMPLATE, MIN_LIKE_EVERY_STEP,
};
use kittentts_rs::{
    create_engine, wav, wav_bytes, BoundedQueue, EngineStatus, Priority, PushOutcome, QueueItem,
    SynthRequest, TtsEngine, TtsError, SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};
use tiklive_rs::{
    normalize_username, ConnectOptions, ConnectionEvent, DisconnectReason, ErrorKind, LiveClient,
    LiveError, LiveEvent, LiveUser, RoomStatus, SessionControl,
};
use tokio::sync::{broadcast, watch, Notify};

use crate::config::{self, PersistedConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnStatus {
    Idle,
    Connecting,
    #[serde(rename = "waiting")]
    WaitingForStream,
    Live,
    Reconnecting,
    Offline,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionState {
    pub status: ConnStatus,
    pub username: String,
    pub room: Option<RoomStatus>,
    pub error: Option<String>,
}

impl Default for ConnectionState {
    fn default() -> Self {
        Self {
            status: ConnStatus::Idle,
            username: String::new(),
            room: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsDto {
    pub received: u64,
    pub spoken: u64,
    pub filtered: u64,
    /// Cumulative number of queue items dropped to keep up with chat.
    pub dropped: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfigDto {
    pub queue_capacity: usize,
    pub auto_connect: bool,
    pub server_port: u16,
    pub lan_enabled: bool,
    pub lan_url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfigUpdate {
    pub queue_capacity: Option<usize>,
    pub auto_connect: Option<bool>,
    pub server_port: Option<u16>,
    pub lan_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateDto {
    pub connection: ConnectionState,
    pub engine: EngineStatus,
    pub edge_engine: EngineStatus,
    pub settings: TtsSettings,
    pub config: AppConfigDto,
    pub queue: QueueSnapshot,
    pub paused: bool,
    pub stats: StatsDto,
    pub server_mode: bool,
    pub native_audio: bool,
    pub engine_note: Option<String>,
    pub data_dir: String,
    pub models: Vec<crate::models::ModelDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ServerEvent {
    State {
        state: AppStateDto,
    },
    Utterance {
        seq: u64,
        item: QueueItem,
        wav: String,
        duration_ms: u64,
    },
    Activity {
        id: u64,
        kind: String,
        user: String,
        text: String,
        /// `queued`, `filtered`, `dropped` or `seen`.
        status: String,
        reason: Option<String>,
    },
    Log {
        level: String,
        message: String,
    },
    ModelProgress(crate::models::ModelProgressEvent),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ChatAuthorRoles {
    pub is_follower: bool,
    pub is_subscriber: bool,
    pub is_moderator: bool,
    pub is_anchor: bool,
}

/// Extracts stable lookup keys for caching live Follow / Subscribe events per session.
pub fn user_cache_keys(user: &LiveUser) -> Vec<String> {
    let mut keys = Vec::with_capacity(2);
    let uid = user.user_id.trim();
    if !uid.is_empty() && uid != "0" {
        keys.push(format!("id:{uid}"));
    }
    let handle = user.unique_id.trim().to_lowercase();
    if !handle.is_empty() {
        keys.push(format!("u:{handle}"));
    }
    keys
}

/// Evaluates the two-checkbox audience filter (Followers & Paid Subscribers).
///
/// - Neither checked -> everyone is allowed.
/// - At least one checked -> anchor & moderators always pass, plus any viewer matching
///   an enabled role either via protobuf flags or the live session caches.
pub fn should_allow_chat_audience(
    chat_only_followers: bool,
    chat_only_subscribers: bool,
    roles: ChatAuthorRoles,
    keys: &[String],
    session_followers: &HashSet<String>,
    session_subscribers: &HashSet<String>,
) -> bool {
    if !chat_only_followers && !chat_only_subscribers {
        return true;
    }
    if roles.is_anchor || roles.is_moderator {
        return true;
    }
    let is_follower = roles.is_follower || keys.iter().any(|k| session_followers.contains(k));
    let is_subscriber =
        roles.is_subscriber || keys.iter().any(|k| session_subscribers.contains(k));
    (chat_only_followers && is_follower) || (chat_only_subscribers && is_subscriber)
}

#[derive(Debug, Default)]
struct AudienceSessionState {
    active_room_id: Option<String>,
    followers: HashSet<String>,
    subscribers: HashSet<String>,
}

impl AudienceSessionState {
    fn clear(&mut self) {
        self.active_room_id = None;
        self.followers.clear();
        self.subscribers.clear();
    }

    fn record_follower(&mut self, user: &LiveUser) {
        for key in user_cache_keys(user) {
            self.followers.insert(key);
        }
    }

    fn record_subscriber(&mut self, user: &LiveUser) {
        for key in user_cache_keys(user) {
            self.subscribers.insert(key);
        }
    }
}

#[derive(Debug, Clone)]
pub struct LikeTrackerConfig {
    pub enabled: bool,
    pub mode: LikeAlertMode,
    pub milestones: Vec<u64>,
    pub every_step: u64,
}

impl From<&TtsSettings> for LikeTrackerConfig {
    fn from(settings: &TtsSettings) -> Self {
        Self {
            enabled: settings.like_alerts_enabled,
            mode: settings.like_alert_mode,
            milestones: sanitize_like_milestones(settings.like_milestones.clone()),
            every_step: settings.like_every_step.max(MIN_LIKE_EVERY_STEP),
        }
    }
}

/// Stateful, monotonic tracker for stream like milestones and intervals.
#[derive(Debug, Clone, Default)]
pub struct LikeMilestoneTracker {
    high_water_mark: Option<u64>,
    next_target: Option<u64>,
}

impl LikeMilestoneTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn high_water_mark(&self) -> Option<u64> {
        self.high_water_mark
    }

    pub fn next_target(&self) -> Option<u64> {
        self.next_target
    }

    /// Resets all tracking state (used on disconnect or room change).
    pub fn reset(&mut self) {
        self.high_water_mark = None;
        self.next_target = None;
    }

    /// Recomputes the next upcoming threshold relative to the current high-water mark
    /// when configuration changes mid-stream, without firing retroactively.
    pub fn sync_config(&mut self, cfg: &LikeTrackerConfig) {
        if let Some(hwm) = self.high_water_mark {
            self.next_target = Self::compute_next_target(hwm, cfg);
        }
    }

    /// Observes a cumulative `total_likes` count from a `LikeEvent`.
    ///
    /// - First packet after connect seeds `high_water_mark` without firing.
    /// - Out-of-order / stale packets (`incoming_total <= high_water_mark`) are ignored.
    /// - Bursts jumping across multiple thresholds coalesce into a single alert for the
    ///   highest crossed milestone and advance `next_target` past all skipped ones.
    pub fn observe(&mut self, incoming_total: u64, cfg: &LikeTrackerConfig) -> Option<u64> {
        let Some(prev_hwm) = self.high_water_mark else {
            self.high_water_mark = Some(incoming_total);
            self.next_target = Self::compute_next_target(incoming_total, cfg);
            return None;
        };

        if incoming_total <= prev_hwm {
            return None;
        }

        self.high_water_mark = Some(incoming_total);
        self.next_target = Self::compute_next_target(incoming_total, cfg);

        if !cfg.enabled {
            return None;
        }

        match cfg.mode {
            LikeAlertMode::Milestones => cfg
                .milestones
                .iter()
                .copied()
                .filter(|&m| m > prev_hwm && m <= incoming_total)
                .max(),
            LikeAlertMode::Every => {
                let step = cfg.every_step.max(MIN_LIKE_EVERY_STEP);
                let highest = (incoming_total / step).saturating_mul(step);
                (highest > prev_hwm && highest > 0).then_some(highest)
            }
        }
    }

    fn compute_next_target(hwm: u64, cfg: &LikeTrackerConfig) -> Option<u64> {
        match cfg.mode {
            LikeAlertMode::Milestones => cfg.milestones.iter().copied().find(|&m| m > hwm),
            LikeAlertMode::Every => {
                let step = cfg.every_step.max(MIN_LIKE_EVERY_STEP);
                (hwm / step).saturating_add(1).checked_mul(step)
            }
        }
    }
}

pub struct Core {
    config_path: PathBuf,
    config: Mutex<PersistedConfig>,
    engine: RwLock<Arc<dyn TtsEngine>>,
    edge_engine: Arc<dyn TtsEngine>,
    pub event_tx: broadcast::Sender<ServerEvent>,
    queue: Mutex<BoundedQueue>,
    pipeline: TextPipeline,
    audience_session: Mutex<AudienceSessionState>,
    like_tracker: Mutex<LikeMilestoneTracker>,
    connection: Mutex<ConnectionState>,
    session: Mutex<Option<SessionControl>>,
    conn_cancel: Mutex<Option<Arc<Notify>>>,
    generation: AtomicU64,
    paused: AtomicBool,
    wake: Notify,
    ack_tx: watch::Sender<u64>,
    ack_rx: watch::Receiver<u64>,
    stats_received: AtomicU64,
    stats_spoken: AtomicU64,
    stats_filtered: AtomicU64,
    activity_id: AtomicU64,
    utterance_seq: AtomicU64,
    active_seq: AtomicU64,
    skip_requested: AtomicBool,
    engine_note: RwLock<Option<String>>,
    active_downloads: Mutex<std::collections::HashSet<String>>,
    server_mode: bool,
    lan_host_active: AtomicBool,
    lan_cancel: Mutex<Option<Arc<Notify>>>,
    native_audio: bool,
    audio_sink: Option<Arc<dyn crate::audio_sink::AudioSink>>,
    playback_cancel: Arc<AtomicBool>,
}

impl Core {
    pub fn new(
        config_path: PathBuf,
        model_override: Option<PathBuf>,
        server_mode: bool,
    ) -> Result<Arc<Self>, String> {
        crate::edge::ensure_default_crypto_provider();
        let persisted = PersistedConfig::load(&config_path);
        let queue_capacity = persisted.queue_capacity.clamp(1, 500);
        let configured_model = persisted.model_dir.clone();
        let has_explicit_override = model_override.is_some();
        let model_dir = model_override
            .or_else(|| config::resolve_model_dir(&config_path, configured_model.as_deref()));

        let real_edge: Arc<dyn TtsEngine> = Arc::new(crate::edge::EdgeEngine::default());
        let (engine, edge_engine, note) = if has_explicit_override {
            let (eng, n) = create_engine(model_dir.as_deref());
            let edge = if eng.is_mock() {
                eng.clone()
            } else {
                real_edge.clone()
            };
            (eng, edge, n)
        } else if let Some(ref dir) = model_dir {
            match kittentts_rs::KittenEngine::from_dir(dir) {
                Ok(onnx) => (
                    Arc::new(onnx) as Arc<dyn TtsEngine>,
                    real_edge.clone(),
                    None,
                ),
                Err(error) => {
                    tracing::warn!(
                        "Could not load local ONNX model at {}: {error}; using online Edge neural voice",
                        dir.display()
                    );
                    (real_edge.clone(), real_edge, None)
                }
            }
        } else {
            // Fresh install with no local ONNX weights yet: default to working Edge neural TTS
            // instead of a broken/mock `tone` voice.
            (real_edge.clone(), real_edge, None)
        };

        let (event_tx, _) = broadcast::channel(512);
        let (ack_tx, ack_rx) = watch::channel(0u64);

        let is_android = crate::android_bridge::is_android();
        let audio_sink: Option<Arc<dyn crate::audio_sink::AudioSink>> = if is_android {
            Some(Arc::new(crate::android_bridge::AndroidAudioSink))
        } else {
            None
        };
        let playback_cancel = Arc::new(AtomicBool::new(false));

        Ok(Arc::new(Self {
            config_path,
            config: Mutex::new(persisted),
            engine: RwLock::new(engine),
            edge_engine,
            event_tx,
            queue: Mutex::new(BoundedQueue::new(queue_capacity)),
            pipeline: TextPipeline::new(),
            audience_session: Mutex::new(AudienceSessionState::default()),
            like_tracker: Mutex::new(LikeMilestoneTracker::new()),
            connection: Mutex::new(ConnectionState::default()),
            session: Mutex::new(None),
            conn_cancel: Mutex::new(None),
            generation: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            wake: Notify::new(),
            ack_tx,
            ack_rx,
            stats_received: AtomicU64::new(0),
            stats_spoken: AtomicU64::new(0),
            stats_filtered: AtomicU64::new(0),
            activity_id: AtomicU64::new(0),
            utterance_seq: AtomicU64::new(0),
            active_seq: AtomicU64::new(0),
            skip_requested: AtomicBool::new(false),
            engine_note: RwLock::new(note),
            active_downloads: Mutex::new(std::collections::HashSet::new()),
            server_mode,
            lan_host_active: AtomicBool::new(false),
            lan_cancel: Mutex::new(None),
            native_audio: is_android,
            audio_sink,
            playback_cancel,
        }))
    }

    pub fn state(&self) -> AppStateDto {
        let settings = self.settings();
        let connection = self
            .connection
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default();
        let queue = self
            .queue
            .lock()
            .map(|q| q.snapshot())
            .unwrap_or(QueueSnapshot {
                active: None,
                items: Vec::new(),
                dropped: 0,
                capacity: kittentts_rs::MAX_QUEUE_SIZE,
            });
        let engine = self
            .engine
            .read()
            .map(|e| e.status())
            .unwrap_or(EngineStatus {
                kind: kittentts_rs::EngineKind::Mock,
                model: "unavailable".into(),
                sample_rate: SAMPLE_RATE,
                voices: Vec::new(),
                threads: 0,
            });
        let engine_note = self
            .engine_note
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        let models = self.get_models();
        AppStateDto {
            connection,
            engine,
            edge_engine: self.edge_engine.status(),
            settings,
            config: self.app_config(),
            paused: self.paused.load(Ordering::Relaxed),
            stats: StatsDto {
                received: self.stats_received.load(Ordering::Relaxed),
                spoken: self.stats_spoken.load(Ordering::Relaxed),
                filtered: self.stats_filtered.load(Ordering::Relaxed),
                dropped: queue.dropped,
            },
            server_mode: self.server_mode,
            native_audio: self.native_audio,
            engine_note,
            data_dir: self
                .config_path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            models,
            queue,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.event_tx.subscribe()
    }

    pub fn emit_state(&self) {
        let _ = self.event_tx.send(ServerEvent::State {
            state: self.state(),
        });
    }

    pub fn log(&self, level: &str, message: impl Into<String>) {
        let _ = self.event_tx.send(ServerEvent::Log {
            level: level.into(),
            message: message.into(),
        });
    }

    fn emit_activity(
        &self,
        kind: &str,
        user: &str,
        text: &str,
        status: &str,
        reason: Option<String>,
    ) {
        let id = self.activity_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.event_tx.send(ServerEvent::Activity {
            id,
            kind: kind.into(),
            user: user.into(),
            text: text.into(),
            status: status.into(),
            reason,
        });
    }

    pub fn settings(&self) -> TtsSettings {
        self.config
            .lock()
            .map(|c| c.settings.clone())
            .unwrap_or_default()
    }

    pub fn app_config(&self) -> AppConfigDto {
        self.config
            .lock()
            .map(|c| AppConfigDto {
                queue_capacity: c.queue_capacity,
                auto_connect: c.auto_connect,
                server_port: c.server_port,
                lan_enabled: c.lan_enabled,
                lan_url: crate::server::lan_url(c.server_port),
            })
            .unwrap_or_else(|_| AppConfigDto {
                queue_capacity: kittentts_rs::MAX_QUEUE_SIZE,
                auto_connect: false,
                server_port: config::DEFAULT_PORT,
                lan_enabled: true,
                lan_url: crate::server::lan_url(config::DEFAULT_PORT),
            })
    }

    pub fn username(&self) -> String {
        self.config
            .lock()
            .map(|c| c.username.clone())
            .unwrap_or_default()
    }

    pub fn auto_connect(&self) -> bool {
        self.config.lock().map(|c| c.auto_connect).unwrap_or(false)
    }

    pub fn lan_enabled(&self) -> bool {
        self.config.lock().map(|c| c.lan_enabled).unwrap_or(true)
    }

    pub fn server_port(&self) -> u16 {
        self.config
            .lock()
            .map(|c| c.server_port)
            .unwrap_or(config::DEFAULT_PORT)
    }

    pub fn enable_background_lan_server(self: &Arc<Self>) {
        self.lan_host_active.store(true, Ordering::SeqCst);
        self.sync_lan_server();
    }

    pub fn sync_lan_server(self: &Arc<Self>) {
        if !self.lan_host_active.load(Ordering::SeqCst) || self.server_mode {
            return;
        }
        if let Some(cancel) = self.lan_cancel.lock().ok().and_then(|mut c| c.take()) {
            cancel.notify_waiters();
        }
        if self.lan_enabled() && tokio::runtime::Handle::try_current().is_ok() {
            let cancel = Arc::new(Notify::new());
            if let Ok(mut slot) = self.lan_cancel.lock() {
                *slot = Some(cancel.clone());
            }
            crate::server::spawn_background_server(self.clone(), self.server_port(), cancel);
        }
    }

    pub fn update_settings(&self, settings: TtsSettings) -> Result<(), String> {
        let mut next = settings;
        next.language = language::normalize_language(&next.language).to_string();
        next.voice = language::voice_for_language(&next.language, &next.voice);
        if next.voice.is_empty() {
            next.voice = "Bella".into();
        }
        next.speed = next.speed.clamp(0.5, 2.0);
        next.volume = if next.volume.is_finite() {
            next.volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        next.max_len = next.max_len.clamp(10, 500);
        next.cooldown_secs = next.cooldown_secs.min(60);
        next.min_gift_diamonds = next.min_gift_diamonds.min(1_000_000);
        next.template = truncate(&next.template, 300);
        next.gift_template = truncate(&next.gift_template, 300);
        if next.gift_template.trim().is_empty() {
            next.gift_template = TtsSettings::default().gift_template;
        }
        next.like_milestones = sanitize_like_milestones(next.like_milestones);
        next.like_every_step = next.like_every_step.max(MIN_LIKE_EVERY_STEP);
        next.like_alert_template = truncate(&next.like_alert_template, 300);
        if next.like_alert_template.trim().is_empty() {
            next.like_alert_template = DEFAULT_LIKE_ALERT_TEMPLATE.to_string();
        }
        next.blacklist = next
            .blacklist
            .into_iter()
            .map(|w| truncate(w.trim(), 60))
            .filter(|w| !w.is_empty())
            .take(200)
            .collect();

        let like_cfg = LikeTrackerConfig::from(&next);
        {
            let mut config = self
                .config
                .lock()
                .map_err(|_| "config lock was poisoned".to_string())?;
            config.volume = next.volume;
            config.settings = next;
        }
        if let Ok(mut tracker) = self.like_tracker.lock() {
            tracker.sync_config(&like_cfg);
        }
        self.pipeline.reset_cooldowns();
        self.save_config();
        self.emit_state();
        Ok(())
    }

    pub fn update_app_config(self: &Arc<Self>, update: AppConfigUpdate) -> Result<(), String> {
        if let Some(capacity) = update.queue_capacity {
            if !(1..=500).contains(&capacity) {
                return Err("Queue capacity must be between 1 and 500".into());
            }
        }
        if update.server_port == Some(0) {
            return Err("Server port must be between 1 and 65535".into());
        }

        let mut lan_changed = false;
        {
            let mut config = self
                .config
                .lock()
                .map_err(|_| "config lock was poisoned".to_string())?;
            if let Some(capacity) = update.queue_capacity {
                config.queue_capacity = capacity;
            }
            if let Some(auto_connect) = update.auto_connect {
                config.auto_connect = auto_connect;
            }
            if let Some(port) = update.server_port {
                if config.server_port != port {
                    config.server_port = port;
                    lan_changed = true;
                }
            }
            if let Some(lan_enabled) = update.lan_enabled {
                if config.lan_enabled != lan_enabled {
                    config.lan_enabled = lan_enabled;
                    lan_changed = true;
                }
            }
        }

        if let Some(capacity) = update.queue_capacity {
            if let Ok(mut queue) = self.queue.lock() {
                queue.set_capacity(capacity);
            }
        }
        if lan_changed {
            self.sync_lan_server();
        }
        self.save_config();
        self.emit_state();
        Ok(())
    }

    fn save_config(&self) {
        let snapshot = self.config.lock().map(|c| c.clone());
        if let Ok(config) = snapshot {
            if let Err(error) = config.save(&self.config_path) {
                self.log("error", format!("could not save settings: {error}"));
            }
        }
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    fn set_connection(&self, generation: u64, next: ConnectionState) {
        if !self.is_current(generation) {
            return;
        }
        let is_active = matches!(
            next.status,
            ConnStatus::Connecting
                | ConnStatus::WaitingForStream
                | ConnStatus::Live
                | ConnStatus::Reconnecting
        );
        if let Ok(mut state) = self.connection.lock() {
            *state = next;
        }
        if is_active {
            crate::android_bridge::start_service();
        } else {
            crate::android_bridge::stop_service();
        }
        self.sync_mobile_notification();
        self.emit_state();
    }

    pub async fn connect(self: &Arc<Self>, input: &str) -> Result<(), String> {
        let username = normalize_username(input);
        if username.len() < 2 {
            return Err("Enter a TikTok username (without the @)".into());
        }

        self.disconnect();

        crate::android_bridge::start_service();

        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.set_connection(
            generation,
            ConnectionState {
                status: ConnStatus::Connecting,
                username: username.clone(),
                room: None,
                error: None,
            },
        );
        {
            let mut config = self
                .config
                .lock()
                .map_err(|_| "config lock was poisoned".to_string())?;
            config.username = username.clone();
        }
        self.save_config();

        let client = LiveClient::new(None)
            .map_err(|error| format!("could not create the TikTok client: {error}"))?;
        let cancel = Arc::new(Notify::new());
        if let Ok(mut slot) = self.conn_cancel.lock() {
            *slot = Some(cancel.clone());
        }

        let core = self.clone();
        tokio::spawn(async move {
            core.pump(generation, username, client, cancel).await;
        });
        Ok(())
    }

    fn reset_session_trackers(&self) {
        if let Ok(mut session) = self.audience_session.lock() {
            session.clear();
        }
        if let Ok(mut tracker) = self.like_tracker.lock() {
            tracker.reset();
        }
    }

    fn on_room_connected(&self, room_id: &str) {
        let mut changed = false;
        if let Ok(mut session) = self.audience_session.lock() {
            if session.active_room_id.as_deref() != Some(room_id) {
                session.clear();
                session.active_room_id = Some(room_id.to_string());
                changed = true;
            }
        }
        if changed {
            if let Ok(mut tracker) = self.like_tracker.lock() {
                tracker.reset();
            }
        }
    }

    pub fn disconnect(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(cancel) = self.conn_cancel.lock().ok().and_then(|mut c| c.take()) {
            cancel.notify_waiters();
        }
        if let Some(control) = self.session.lock().ok().and_then(|mut s| s.take()) {
            control.disconnect();
        }
        self.reset_session_trackers();
        if let Ok(mut state) = self.connection.lock() {
            let username = state.username.clone();
            *state = ConnectionState {
                status: ConnStatus::Idle,
                username,
                room: None,
                error: None,
            };
        }
        self.sync_mobile_notification();
        crate::android_bridge::stop_service();
        self.emit_state();
    }

    async fn pump(
        self: Arc<Self>,
        generation: u64,
        username: String,
        client: LiveClient,
        cancel: Arc<Notify>,
    ) {
        let mut last_error: Option<String> = None;
        let mut initial_room: Option<RoomStatus> = None;

        'outer: loop {
            if !self.is_current(generation) {
                return;
            }

            let mut options = ConnectOptions::default();
            if let Some(ref room) = initial_room {
                if !room.room_id.is_empty() {
                    options.room_id = Some(room.room_id.clone());
                }
            }

            let mut session = client.connect(&username, options);
            if let Ok(mut slot) = self.session.lock() {
                *slot = Some(session.control());
            }

            let mut should_poll_offline = false;
            let mut offline_message: Option<String> = None;

            loop {
                let next_event = tokio::select! {
                    ev = session.recv() => ev,
                    _ = cancel.notified() => {
                        session.disconnect();
                        return;
                    }
                };
                let Some(event) = next_event else {
                    break;
                };
                if !self.is_current(generation) {
                    session.disconnect();
                    return;
                }

                match event {
                    ConnectionEvent::Connected { room_id, room, .. } => {
                        self.on_room_connected(&room_id);
                        let room = room.or_else(|| initial_room.take()).or_else(|| {
                            Some(RoomStatus {
                                room_id,
                                is_live: true,
                                ..Default::default()
                            })
                        });
                        last_error = None;
                        self.set_connection(
                            generation,
                            ConnectionState {
                                status: ConnStatus::Live,
                                username: username.clone(),
                                room,
                                error: None,
                            },
                        );
                        self.log("info", format!("connected to @{username}'s LIVE"));
                    }
                    ConnectionEvent::Event(event) => match event {
                        LiveEvent::StreamEnd { reason, .. } => {
                            self.reset_session_trackers();
                            let msg = if reason.is_empty() {
                                format!("Waiting for @{username} to go live...")
                            } else {
                                format!("LIVE ended ({reason}) • Waiting for @{username} to go live...")
                            };
                            self.log("info", format!("@{username}'s LIVE ended; waiting for next stream"));
                            should_poll_offline = true;
                            offline_message = Some(msg);
                            break;
                        }
                        other => self.handle_live_event(other),
                    },
                    ConnectionEvent::Disconnected {
                        reason,
                        will_reconnect,
                        detail,
                    } => {
                        if will_reconnect {
                            last_error = detail.clone();
                            self.set_connection(
                                generation,
                                ConnectionState {
                                    status: ConnStatus::Reconnecting,
                                    username: username.clone(),
                                    room: None,
                                    error: detail,
                                },
                            );
                        } else if matches!(
                            reason,
                            DisconnectReason::Offline | DisconnectReason::StreamEnd
                        ) {
                            should_poll_offline = true;
                            offline_message =
                                Some(format!("Waiting for @{username} to go live..."));
                            break;
                        } else {
                            let message = detail.unwrap_or_else(|| "connection lost".into());
                            last_error = Some(message.clone());
                            self.set_connection(
                                generation,
                                ConnectionState {
                                    status: ConnStatus::Error,
                                    username: username.clone(),
                                    room: None,
                                    error: Some(message),
                                },
                            );
                            break 'outer;
                        }
                    }
                    ConnectionEvent::Error { message, kind } => {
                        if kind == ErrorKind::Offline {
                            should_poll_offline = true;
                            offline_message =
                                Some(format!("Waiting for @{username} to go live..."));
                            break;
                        } else {
                            last_error = Some(message.clone());
                            self.set_connection(
                                generation,
                                ConnectionState {
                                    status: ConnStatus::Error,
                                    username: username.clone(),
                                    room: None,
                                    error: Some(message),
                                },
                            );
                            break 'outer;
                        }
                    }
                }
            }

            session.disconnect();
            if let Ok(mut slot) = self.session.lock() {
                *slot = None;
            }
            initial_room = None;

            if !self.is_current(generation) {
                return;
            }

            if !should_poll_offline {
                break 'outer;
            }

            let wait_msg = offline_message
                .unwrap_or_else(|| format!("Waiting for @{username} to go live..."));
            self.set_connection(
                generation,
                ConnectionState {
                    status: ConnStatus::WaitingForStream,
                    username: username.clone(),
                    room: None,
                    error: Some(wait_msg),
                },
            );

            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = cancel.notified() => return,
                }
                if !self.is_current(generation) {
                    return;
                }

                let check = tokio::select! {
                    res = tokio::time::timeout(
                        Duration::from_secs(15),
                        client.web().room_status(&username),
                    ) => res,
                    _ = cancel.notified() => return,
                };
                if !self.is_current(generation) {
                    return;
                }

                match check {
                    Ok(Ok(room)) if room.is_live && !room.room_id.is_empty() => {
                        self.log(
                            "info",
                            format!("@{username} is now LIVE — connecting..."),
                        );
                        self.set_connection(
                            generation,
                            ConnectionState {
                                status: ConnStatus::Connecting,
                                username: username.clone(),
                                room: Some(room.clone()),
                                error: None,
                            },
                        );
                        initial_room = Some(room);
                        continue 'outer;
                    }
                    Ok(Ok(_)) | Ok(Err(LiveError::UserOffline(_))) => {
                        // Streamer is still offline; keep polling every 5 seconds.
                    }
                    Ok(Err(err)) if err.is_not_found() => {
                        let msg = err.to_string();
                        last_error = Some(msg.clone());
                        self.set_connection(
                            generation,
                            ConnectionState {
                                status: ConnStatus::Error,
                                username: username.clone(),
                                room: None,
                                error: Some(msg),
                            },
                        );
                        break 'outer;
                    }
                    Ok(Err(err)) => {
                        tracing::debug!("poll check for @{username} failed: {err}");
                    }
                    Err(_) => {
                        tracing::debug!("poll check for @{username} timed out");
                    }
                }
            }
        }

        if !self.is_current(generation) {
            return;
        }
        if let Ok(mut slot) = self.session.lock() {
            *slot = None;
        }
        if let Ok(mut slot) = self.conn_cancel.lock() {
            *slot = None;
        }
        if let Ok(mut state) = self.connection.lock() {
            if matches!(
                state.status,
                ConnStatus::Live
                    | ConnStatus::WaitingForStream
                    | ConnStatus::Reconnecting
                    | ConnStatus::Connecting
            ) {
                state.status = if last_error.is_some() {
                    ConnStatus::Error
                } else {
                    ConnStatus::Idle
                };
                state.room = None;
                state.error = last_error;
            }
        }
        self.sync_mobile_notification();
        self.emit_state();
    }

    fn handle_live_event(&self, event: LiveEvent) {
        let settings = self.settings();
        match event {
            LiveEvent::Chat {
                user,
                comment,
                is_follower,
                is_subscriber,
                is_moderator,
                is_anchor,
                ..
            } => {
                self.stats_received.fetch_add(1, Ordering::Relaxed);
                let display = user.display_name().to_string();
                let keys = user_cache_keys(&user);
                let roles = ChatAuthorRoles {
                    is_follower,
                    is_subscriber,
                    is_moderator,
                    is_anchor,
                };
                let allowed = self
                    .audience_session
                    .lock()
                    .map(|session| {
                        should_allow_chat_audience(
                            settings.chat_only_followers,
                            settings.chat_only_subscribers,
                            roles,
                            &keys,
                            &session.followers,
                            &session.subscribers,
                        )
                    })
                    .unwrap_or(true);
                if !allowed {
                    self.stats_filtered.fetch_add(1, Ordering::Relaxed);
                    let reason = match (settings.chat_only_followers, settings.chat_only_subscribers)
                    {
                        (true, true) => "followers & paid subscribers only",
                        (true, false) => "followers only",
                        (false, true) => "paid subscribers only",
                        (false, false) => "audience filter",
                    };
                    self.emit_activity("chat", &display, &comment, "filtered", Some(reason.into()));
                    return;
                }
                match self
                    .pipeline
                    .prepare_chat(&settings, &display, &user.unique_id, &comment)
                {
                    Ok(prepared) => {
                        self.push_item(
                            "chat",
                            Priority::Normal,
                            display.clone(),
                            user.unique_id.clone(),
                            prepared.spoken,
                            prepared.raw,
                            &settings,
                            &prepared.language,
                        );
                    }
                    Err(reason) => {
                        self.stats_filtered.fetch_add(1, Ordering::Relaxed);
                        self.emit_activity(
                            "chat",
                            &display,
                            &comment,
                            "filtered",
                            Some(filter_message(&reason)),
                        );
                    }
                }
            }
            LiveEvent::Gift {
                user,
                gift_name,
                diamond_count,
                repeat_count,
                streaking,
                total_diamonds,
                ..
            } => {
                if streaking {
                    return;
                }
                self.stats_received.fetch_add(1, Ordering::Relaxed);
                let display = user.display_name().to_string();
                let count = repeat_count.max(1);
                let diamonds = total_diamonds.max(diamond_count.saturating_mul(count));
                match self.pipeline.prepare_gift(
                    &settings,
                    &display,
                    &user.unique_id,
                    &gift_name,
                    count,
                    diamonds,
                ) {
                    Ok(prepared) => {
                        self.push_item(
                            "gift",
                            Priority::High,
                            display.clone(),
                            user.unique_id.clone(),
                            prepared.spoken,
                            prepared.raw,
                            &settings,
                            &prepared.language,
                        );
                    }
                    Err(reason) => {
                        if settings.read_gifts {
                            self.stats_filtered.fetch_add(1, Ordering::Relaxed);
                        }
                        self.emit_activity(
                            "gift",
                            &display,
                            &format!("{gift_name} x{count}"),
                            "filtered",
                            Some(filter_message(&reason)),
                        );
                    }
                }
            }
            LiveEvent::Like {
                total_like_count, ..
            } => {
                let like_cfg = LikeTrackerConfig::from(&settings);
                let triggered = self
                    .like_tracker
                    .lock()
                    .ok()
                    .and_then(|mut tracker| tracker.observe(total_like_count, &like_cfg));
                if let Some(milestone) = triggered {
                    self.stats_received.fetch_add(1, Ordering::Relaxed);
                    match self.pipeline.prepare_like_alert(&settings, milestone) {
                        Ok(prepared) => {
                            self.push_item(
                                "like",
                                Priority::High,
                                "Stream Likes".into(),
                                String::new(),
                                prepared.spoken,
                                prepared.raw,
                                &settings,
                                &prepared.language,
                            );
                        }
                        Err(reason) => {
                            self.stats_filtered.fetch_add(1, Ordering::Relaxed);
                            self.emit_activity(
                                "like",
                                "Stream Likes",
                                &format!("{milestone} likes"),
                                "filtered",
                                Some(filter_message(&reason)),
                            );
                        }
                    }
                }
            }
            LiveEvent::Follow { user, .. } => {
                if let Ok(mut session) = self.audience_session.lock() {
                    session.record_follower(&user);
                }
                self.emit_activity("follow", user.display_name(), "followed", "seen", None);
            }
            LiveEvent::Share { user, .. } => {
                self.emit_activity(
                    "share",
                    user.display_name(),
                    "shared the LIVE",
                    "seen",
                    None,
                );
            }
            LiveEvent::Subscribe {
                user, sub_month, ..
            } => {
                if let Ok(mut session) = self.audience_session.lock() {
                    session.record_subscriber(&user);
                }
                self.emit_activity(
                    "subscribe",
                    user.display_name(),
                    &if sub_month > 1 {
                        format!("resubscribed for {sub_month} months")
                    } else {
                        "subscribed".to_string()
                    },
                    "seen",
                    None,
                );
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_item(
        &self,
        kind: &str,
        priority: Priority,
        user: String,
        unique_id: String,
        text: String,
        raw: String,
        settings: &TtsSettings,
        language: &str,
    ) {
        let voice = language::voice_for_language(language, &settings.voice);
        let item = {
            let mut queue = match self.queue.lock() {
                Ok(queue) => queue,
                Err(_) => return,
            };
            QueueItem {
                id: queue.next_id(),
                user: user.clone(),
                unique_id,
                text,
                raw: raw.clone(),
                language: language.into(),
                priority,
                kind: kind.into(),
                voice,
                speed: settings.speed,
                created_at: now_ms(),
            }
        };
        let id = item.id;
        let outcome = self
            .queue
            .lock()
            .map(|mut queue| queue.enqueue(item))
            .unwrap_or(PushOutcome::Rejected(QueueItem {
                id,
                user: user.clone(),
                unique_id: String::new(),
                text: String::new(),
                raw: raw.clone(),
                language: language.into(),
                priority,
                kind: kind.into(),
                voice: language::voice_for_language(language, &settings.voice),
                speed: settings.speed,
                created_at: now_ms(),
            }));

        let (status, reason) = match outcome {
            PushOutcome::Enqueued { .. } => ("queued", None),
            PushOutcome::Evicted(evicted) => (
                "queued",
                Some(format!("dropped older message from {}", evicted.user)),
            ),
            PushOutcome::Rejected(_) => ("dropped", Some("queue is full".into())),
        };
        self.emit_activity(kind, &user, &raw, status, reason);
        self.sync_mobile_notification();
        self.emit_state();
        self.wake.notify_one();
    }

    pub fn ack(&self, seq: u64) {
        if seq == 0 {
            return;
        }
        let current = *self.ack_tx.borrow();
        if seq > current {
            self.ack_tx.send_replace(seq);
        }
    }

    pub fn playback_cancel(&self) -> Arc<AtomicBool> {
        self.playback_cancel.clone()
    }

    pub fn skip(&self) {
        self.playback_cancel.store(true, Ordering::SeqCst);
        if let Some(sink) = &self.audio_sink {
            sink.stop();
        }
        let has_active = self
            .queue
            .lock()
            .map(|queue| queue.active().is_some())
            .unwrap_or(false);
        if !has_active {
            return;
        }
        let active = self.active_seq.load(Ordering::SeqCst);
        if active > 0 {
            // Playing: acknowledge the utterance so the loop moves on.
            self.ack(active);
        } else {
            // Still synthesizing: drop the audio when it is ready.
            self.skip_requested.store(true, Ordering::SeqCst);
        }
        self.sync_mobile_notification();
        self.emit_state();
    }

    pub fn clear_queue(&self) -> usize {
        let removed = self
            .queue
            .lock()
            .map(|mut queue| queue.clear_pending())
            .unwrap_or(0);
        if removed > 0 {
            self.log("info", format!("cleared {removed} queued messages"));
        }
        self.sync_mobile_notification();
        self.emit_state();
        removed
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
        if paused {
            self.playback_cancel.store(true, Ordering::SeqCst);
            if let Some(sink) = &self.audio_sink {
                sink.stop();
            }
        } else {
            self.wake.notify_one();
        }
        self.sync_mobile_notification();
        self.emit_state();
    }

    pub fn handle_notification_action(self: &Arc<Self>, action: &str) {
        match action {
            "com.sanichka.yapper.ACTION_START_RESUME" | "ACTION_START_RESUME" | "start" | "resume" => {
                if self.paused.load(Ordering::SeqCst) {
                    self.set_paused(false);
                } else {
                    let status = self
                        .connection
                        .lock()
                        .map(|c| c.status)
                        .unwrap_or(ConnStatus::Idle);
                    if matches!(
                        status,
                        ConnStatus::Idle | ConnStatus::Offline | ConnStatus::Error
                    ) {
                        let username = self.username();
                        if !username.is_empty() {
                            let core = self.clone();
                            tokio::spawn(async move {
                                if let Err(e) = core.connect(&username).await {
                                    core.log("error", format!("Failed to connect: {e}"));
                                }
                            });
                        }
                    }
                }
            }
            "com.sanichka.yapper.ACTION_STOP_PAUSE" | "ACTION_STOP_PAUSE" | "stop" | "pause" => {
                self.set_paused(true);
            }
            "com.sanichka.yapper.ACTION_SKIP" | "ACTION_SKIP" | "skip" => {
                self.skip();
            }
            other => {
                tracing::warn!("Unknown notification action: {other}");
            }
        }
    }

    pub fn sync_mobile_notification(&self) {
        if !crate::android_bridge::is_android() {
            return;
        }
        let (status, username) = {
            let conn = self.connection.lock().ok();
            (
                conn.as_ref().map(|c| c.status).unwrap_or(ConnStatus::Idle),
                conn.as_ref().map(|c| c.username.clone()).unwrap_or_default(),
            )
        };
        let is_paused = self.paused.load(Ordering::SeqCst);
        let is_connected = matches!(
            status,
            ConnStatus::Live | ConnStatus::WaitingForStream | ConnStatus::Reconnecting
        );

        let title = match status {
            ConnStatus::Live => {
                if is_paused {
                    format!("Yapper • Paused (@{username})")
                } else {
                    format!("Yapper • Connected to @{username}")
                }
            }
            ConnStatus::Connecting => format!("Yapper • Connecting to @{username}..."),
            ConnStatus::WaitingForStream => format!("Yapper • Waiting for @{username}..."),
            ConnStatus::Reconnecting => format!("Yapper • Reconnecting to @{username}..."),
            ConnStatus::Offline => "Yapper • Stream Offline".to_string(),
            ConnStatus::Error => "Yapper • Connection Error".to_string(),
            ConnStatus::Idle => {
                if is_paused {
                    "Yapper • Paused".to_string()
                } else if !username.is_empty() {
                    format!("Yapper • Idle (@{username})")
                } else {
                    "Yapper • Idle".to_string()
                }
            }
        };

        let (active_item, queue_depth) = self
            .queue
            .lock()
            .map(|q| (q.active_item(), q.pending_len()))
            .unwrap_or((None, 0));

        let text = if let Some(item) = active_item {
            format!("{}: {} (Queue: {queue_depth})", item.user, item.raw)
        } else if queue_depth > 0 {
            format!("Queue: {queue_depth} message(s) waiting")
        } else if status == ConnStatus::WaitingForStream {
            format!("Waiting for @{username} to go live (checking every 5s)...")
        } else {
            "Listening to live stream...".to_string()
        };

        crate::android_bridge::update_notification(
            &title,
            &text,
            queue_depth,
            is_paused,
            is_connected,
        );
    }

    pub fn speak(self: &Arc<Self>, text: &str) -> Result<(), String> {
        let raw = text.trim();
        if raw.is_empty() {
            return Err("Nothing to speak".into());
        }
        let settings = self.settings();
        let (cleaned, _) = kittentts_rs::clean_text(raw, settings.max_len);
        if cleaned.is_empty() {
            self.log("info", format!("skipped emote-only test message: {raw}"));
            return Ok(());
        }
        let language = language::resolve_language(&settings.language, &cleaned);
        self.push_item(
            "test",
            Priority::High,
            "Test".into(),
            "test".into(),
            cleaned,
            raw.to_string(),
            &settings,
            language,
        );
        Ok(())
    }

    async fn synthesize_item(&self, item: &QueueItem) -> Result<Vec<f32>, TtsError> {
        let cleaned = kittentts_rs::strip_emotes(&item.text);
        if cleaned.is_empty() {
            return Err(TtsError::BadText("empty text".into()));
        }

        let is_auto_mixed = (item.language == language::AUTO
            || (item.language != language::UKRAINIAN && language::is_mixed(&cleaned)))
            && language::is_mixed(&cleaned);

        if is_auto_mixed {
            let segments = language::split_by_language(&cleaned);
            if segments.is_empty() {
                return Err(TtsError::BadText("empty text".into()));
            }

            let local_engine = self
                .engine
                .read()
                .map(|e| e.clone())
                .unwrap_or_else(|_| self.edge_engine.clone());
            let edge_engine = self.edge_engine.clone();
            let item_voice = item.voice.clone();
            let speed = item.speed;

            let tasks: Vec<_> = segments
                .into_iter()
                .filter_map(|seg| {
                    let seg_text = seg.text.trim().to_string();
                    if seg_text.is_empty() {
                        return None;
                    }
                    let (engine, voice) = if seg.language == language::UKRAINIAN {
                        (
                            edge_engine.clone(),
                            language::voice_for_language(language::UKRAINIAN, &item_voice),
                        )
                    } else {
                        (
                            local_engine.clone(),
                            language::voice_for_language(language::ENGLISH, &item_voice),
                        )
                    };
                    let req = SynthRequest {
                        text: seg_text,
                        voice,
                        speed,
                    };
                    Some(tokio::task::spawn_blocking(move || engine.synthesize(&req)))
                })
                .collect();

            let results = futures_util::future::join_all(tasks).await;
            let mut all_samples: Vec<f32> = Vec::new();
            let mut last_error: Option<TtsError> = None;
            let pause_samples = (kittentts_rs::SAMPLE_RATE as f32 * 0.050) as usize;

            for res in results {
                match res {
                    Ok(Ok(samples)) if !samples.is_empty() => {
                        if !all_samples.is_empty() {
                            all_samples.extend(std::iter::repeat_n(0.0f32, pause_samples));
                        }
                        all_samples.extend(samples);
                    }
                    Ok(Err(err)) => {
                        tracing::warn!("Failed segment synthesis: {err}");
                        last_error = Some(err);
                    }
                    Err(join_err) => {
                        tracing::warn!("Synthesis task panicked: {join_err}");
                        last_error = Some(TtsError::Service(join_err.to_string()));
                    }
                    _ => {}
                }
            }

            if all_samples.is_empty() {
                if let Some(err) = last_error {
                    return Err(err);
                }
                return Err(TtsError::EmptyAudio);
            }
            return Ok(all_samples);
        }

        if item.language == language::UKRAINIAN
            || (item.language == language::AUTO && language::has_cyrillic(&cleaned))
        {
            let synth_text = language::normalize_mixed_for_uk(&cleaned);
            let voice = language::voice_for_language(language::UKRAINIAN, &item.voice);
            let edge = self.edge_engine.clone();
            let req = SynthRequest {
                text: synth_text,
                voice,
                speed: item.speed,
            };
            let res = tokio::task::spawn_blocking(move || edge.synthesize(&req)).await;
            return match res {
                Ok(inner) => inner,
                Err(join_err) => Err(TtsError::Service(join_err.to_string())),
            };
        }

        let engine = self
            .engine
            .read()
            .map(|engine| engine.clone())
            .unwrap_or_else(|_| self.edge_engine.clone());
        let request = SynthRequest {
            text: cleaned,
            voice: language::voice_for_language(language::ENGLISH, &item.voice),
            speed: item.speed,
        };
        let res = tokio::task::spawn_blocking(move || engine.synthesize(&request)).await;
        match res {
            Ok(inner) => inner,
            Err(join_err) => Err(TtsError::Service(join_err.to_string())),
        }
    }

    pub async fn run_synth_loop(self: Arc<Self>) {
        loop {
            if self.paused.load(Ordering::SeqCst) {
                self.wake.notified().await;
                continue;
            }

            let next = self
                .queue
                .lock()
                .ok()
                .and_then(|mut queue| queue.take_next());
            let Some(item) = next else {
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
                continue;
            };
            self.emit_state();

            let sample_rate = kittentts_rs::SAMPLE_RATE;
            let label = format!("{}: {}", item.user, item.raw);
            let result = self.synthesize_item(&item).await;
            let skip = self.skip_requested.swap(false, Ordering::SeqCst);

            match result {
                Ok(samples) if !skip => {
                    let duration_ms = wav::duration_ms(samples.len(), sample_rate);
                    let bytes = wav_bytes(&samples, sample_rate);
                    let audio = base64::engine::general_purpose::STANDARD.encode(bytes);
                    let seq = self.utterance_seq.fetch_add(1, Ordering::SeqCst) + 1;
                    self.active_seq.store(seq, Ordering::SeqCst);
                    self.stats_spoken.fetch_add(1, Ordering::Relaxed);
                    self.playback_cancel.store(false, Ordering::SeqCst);

                    let _ = self.event_tx.send(ServerEvent::Utterance {
                        seq,
                        item: item.clone(),
                        wav: audio,
                        duration_ms,
                    });
                    self.sync_mobile_notification();

                    if let Some(sink) = &self.audio_sink {
                        let cancel = self.playback_cancel.clone();
                        let volume = self.settings().volume;
                        if let Err(e) = sink.play(seq, &samples, sample_rate, volume, cancel) {
                            tracing::error!("Audio sink playback error: {e}");
                        }
                    }

                    self.wait_for_ack(seq, duration_ms).await;
                    self.active_seq.store(0, Ordering::SeqCst);
                    self.skip_requested.store(false, Ordering::SeqCst);
                }
                Ok(_) => {
                    self.log("info", format!("skipped {label}"));
                }
                Err(error) => {
                    self.stats_filtered.fetch_add(1, Ordering::Relaxed);
                    self.log("error", format!("TTS failed for {label}: {error}"));
                }
            }

            if let Ok(mut queue) = self.queue.lock() {
                queue.finish_active();
            }
            self.sync_mobile_notification();
            self.emit_state();
        }
    }

    async fn wait_for_ack(&self, seq: u64, duration_ms: u64) {
        let mut rx = self.ack_rx.clone();
        let wait = async {
            while *rx.borrow() < seq {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        };
        let timeout = tokio::time::sleep(Duration::from_millis(duration_ms.saturating_add(5_000)));
        tokio::select! {
            _ = wait => {}
            _ = timeout => {}
        }
    }

    pub fn models_dir(&self) -> PathBuf {
        self.config_path
            .parent()
            .map(|p| p.join("models"))
            .unwrap_or_else(config::local_models_dir)
    }

    pub fn active_model_dir(&self) -> Option<PathBuf> {
        let configured = self.config.lock().ok()?.model_dir.clone();
        config::resolve_model_dir(&self.config_path, configured.as_deref())
    }

    pub fn get_models(&self) -> Vec<crate::models::ModelDto> {
        let roots = config::candidate_models_roots(&self.config_path);
        crate::models::list_models_in_roots(&roots, self.active_model_dir().as_deref())
    }

    pub async fn download_model(self: &Arc<Self>, model_id: String) -> Result<(), String> {
        {
            let mut active = self.active_downloads.lock().map_err(|e| e.to_string())?;
            if active.contains(&model_id) {
                return Err(format!("Download already in progress for {model_id}"));
            }
            active.insert(model_id.clone());
        }

        let models_dir = self.models_dir();
        let event_tx = self.event_tx.clone();
        let mid = model_id.clone();
        let result = crate::models::download_model(
            models_dir.clone(),
            model_id.clone(),
            move |ev| {
                let _ = event_tx.send(ServerEvent::ModelProgress(ev));
            },
            None,
        )
        .await;

        {
            if let Ok(mut active) = self.active_downloads.lock() {
                active.remove(&model_id);
            }
        }

        match result {
            Ok(target_dir) => {
                match kittentts_rs::KittenEngine::from_dir(&target_dir) {
                    Ok(new_engine) => {
                        if let Ok(mut engine) = self.engine.write() {
                            *engine = Arc::new(new_engine);
                        }
                        if let Ok(mut note) = self.engine_note.write() {
                            *note = None;
                        }
                        if let Ok(mut config) = self.config.lock() {
                            config.model_dir = Some(target_dir.display().to_string());
                            let _ = config.save(&self.config_path);
                        }
                        self.emit_state();
                        self.log("info", format!("Activated KittenTTS model: {mid}"));
                        Ok(())
                    }
                    Err(e) => {
                        let err = format!("Failed to initialize downloaded engine: {e}");
                        self.log("error", &err);
                        Err(err)
                    }
                }
            }
            Err(e) => {
                self.log("error", format!("Failed to download model {model_id}: {e}"));
                Err(e)
            }
        }
    }

    pub fn switch_model(self: &Arc<Self>, model_id: &str) -> Result<(), String> {
        let roots = config::candidate_models_roots(&self.config_path);
        let found_dir = roots
            .iter()
            .map(|r| r.join(model_id))
            .find(|d| config::contains_onnx(d));

        let Some(target_dir) = found_dir else {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let core = self.clone();
                let mid = model_id.to_string();
                self.log(
                    "info",
                    format!("Model {model_id} not found locally; auto-downloading in background..."),
                );
                handle.spawn(async move {
                    let _ = core.download_model(mid).await;
                });
                return Ok(());
            }
            return Err(format!(
                "Model directory does not exist in {}",
                self.models_dir().display()
            ));
        };

        let new_engine = kittentts_rs::KittenEngine::from_dir(&target_dir)
            .map_err(|e| format!("Failed to load model from {}: {e}", target_dir.display()))?;

        if let Ok(mut engine) = self.engine.write() {
            *engine = Arc::new(new_engine);
        }
        if let Ok(mut note) = self.engine_note.write() {
            *note = None;
        }
        if let Ok(mut config) = self.config.lock() {
            config.model_dir = Some(target_dir.display().to_string());
            let _ = config.save(&self.config_path);
        }
        self.emit_state();
        self.log("info", format!("Switched to model {model_id}"));
        Ok(())
    }

    pub fn delete_model(&self, model_id: &str) -> Result<(), String> {
        let models_dir = self.models_dir();
        let target_dir = models_dir.join(model_id);
        if !target_dir.exists() {
            return Ok(());
        }

        let is_active = self
            .active_model_dir()
            .and_then(|p| p.file_name().map(|n| n == model_id))
            .unwrap_or(false);

        if is_active {
            if let Ok(mut engine) = self.engine.write() {
                *engine = self.edge_engine.clone();
            }
            if let Ok(mut engine_note) = self.engine_note.write() {
                *engine_note = Some(
                    "Using Edge neural TTS (no local KittenTTS model installed)".to_string(),
                );
            }
            if let Ok(mut config) = self.config.lock() {
                config.model_dir = None;
                let _ = config.save(&self.config_path);
            }
        }

        std::fs::remove_dir_all(&target_dir)
            .map_err(|e| format!("Failed to delete {}: {e}", target_dir.display()))?;

        self.emit_state();
        self.log("info", format!("Deleted model {model_id}"));
        Ok(())
    }
}

fn filter_message(reason: &FilterReason) -> String {
    reason.message()
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max).collect()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kittentts_rs::Phonemizer;
    use std::time::Instant;

    fn temp_config(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("yapper-core-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (dir.join("config.json"), dir)
    }

    #[test]
    fn updates_app_config_and_queue_capacity() {
        let (path, dir) = temp_config("update");
        let core = Core::new(path.clone(), Some(dir.join("missing-model")), true).unwrap();

        core.update_app_config(AppConfigUpdate {
            queue_capacity: Some(7),
            auto_connect: Some(true),
            server_port: Some(9099),
            lan_enabled: Some(false),
        })
        .unwrap();

        let state = core.state();
        assert_eq!(state.config.queue_capacity, 7);
        assert!(state.config.auto_connect);
        assert_eq!(state.config.server_port, 9099);
        assert!(!state.config.lan_enabled);
        assert_eq!(state.queue.capacity, 7);

        let persisted = PersistedConfig::load(&path);
        assert_eq!(persisted.queue_capacity, 7);
        assert!(persisted.auto_connect);
        assert_eq!(persisted.server_port, 9099);
        assert!(!persisted.lan_enabled);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_invalid_app_config() {
        let (path, dir) = temp_config("invalid");
        let core = Core::new(path, Some(dir.join("missing-model")), true).unwrap();

        assert!(core
            .update_app_config(AppConfigUpdate {
                queue_capacity: Some(0),
                auto_connect: None,
                server_port: None,
                lan_enabled: None,
            })
            .is_err());
        assert!(core
            .update_app_config(AppConfigUpdate {
                queue_capacity: Some(501),
                auto_connect: None,
                server_port: None,
                lan_enabled: None,
            })
            .is_err());
        assert!(core
            .update_app_config(AppConfigUpdate {
                queue_capacity: None,
                auto_connect: None,
                server_port: Some(0),
                lan_enabled: None,
            })
            .is_err());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fresh_install_never_defaults_to_mock_tone_voice() {
        let (path, dir) = temp_config("fresh-install");
        let core = Core::new(path, None, false).unwrap();
        let state = core.state();
        assert_ne!(
            state.engine.model, "tone",
            "Fresh production install must never default to mock 'tone' voice"
        );
        assert!(
            state.config.lan_url.starts_with("http://") && !state.config.lan_url.contains("<this-computer-ip>"),
            "LAN URL must be a real resolved URL, got: {}",
            state.config.lan_url
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn emote_stripping_and_silent_skip_suite() {
        let t0 = Instant::now();
        let (c1, _) = kittentts_rs::clean_text("Test multiple мови в одному sentence [laugh]", 240);
        let (c2, _) = kittentts_rs::clean_text("Привіт [laugh] як справи [smile]?", 240);
        let (c3, _) = kittentts_rs::clean_text("[laugh][cry]", 240);
        let (c4, _) = kittentts_rs::clean_text("  [laugh]   [smile]  [complacent]  ", 240);
        let elapsed = t0.elapsed();

        println!(
            "[Emote Stripping Suite] elapsed={:?}\n  c1 => {:?}\n  c2 => {:?}\n  c3 => {:?}\n  c4 => {:?}",
            elapsed, c1, c2, c3, c4
        );

        assert_eq!(c1, "Test multiple мови в одному sentence");
        assert!(!c1.contains("laugh"));
        assert_eq!(c2, "Привіт як справи?");
        assert!(!c2.contains("laugh") && !c2.contains("smile"));
        assert_eq!(c3, "");
        assert_eq!(c4, "");

        let (path, dir) = temp_config("emote-skip");
        let core = Core::new(path, Some(dir.join("missing-model")), true).unwrap();
        core.speak("[laugh] [smile]").unwrap();
        assert_eq!(
            core.state().queue.items.len(),
            0,
            "Emote-only messages must be skipped silently without queuing"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn mixed_uk_en_proportions_completeness_and_latency_benchmark() {
        let (path, dir) = temp_config("mixed-bench");
        let core = Core::new(path, Some(dir.join("missing-model")), true).unwrap();
        let g2p = kittentts_rs::EnglishG2p::new();

        let cases = [
            (
                "50/50 Mix (Target Case)",
                "Test multiple мови в одному sentence [laugh]",
                vec!["мультіпл", "сентенс", "мови", "одному"],
                vec!["ˈmʌltɪpəl", "ˈsɛntəns"],
            ),
            (
                "80/20 Mostly Ukrainian",
                "Привіт стрімер, сьогодні дуже cool вайб на цьому live ефірі [smile]",
                vec!["привіт", "стрімер", "кул", "лайв", "ефірі"],
                vec!["kuːl", "laɪv"],
            ),
            (
                "20/80 Mostly English",
                "Hello everyone, цей stream looks absolutely amazing сьогодні [laugh]",
                vec!["хеллоу", "стрім", "лукс", "амейзінг", "сьогодні"],
                vec!["stɹiːm", "lʊks"],
            ),
            (
                "1:1 Alternating Words",
                "One один two два three три four чотири end кінець",
                vec!["ван", "один", "ту", "два", "срі", "три", "фор", "чотири", "енд", "кінець"],
                vec!["wʌn", "tuː", "θɹiː", "fɔːɹ", "ɛnd"],
            ),
        ];

        println!("\n=== Mixed UK/EN Proportions, Phonetics & Latency Benchmark ===");
        for (idx, (label, input, expected_uk_substrings, expected_ipa_substrings)) in
            cases.iter().enumerate()
        {
            let t0 = Instant::now();
            let (cleaned, _) = kittentts_rs::clean_text(input, 240);
            let uk_normalized = language::normalize_mixed_for_uk(&cleaned);
            let ipa = g2p.phonemize(&cleaned).unwrap();

            let item = QueueItem {
                id: (idx + 1) as u64,
                user: "Tester".into(),
                unique_id: "tester".into(),
                text: input.to_string(),
                raw: input.to_string(),
                language: language::AUTO.into(),
                priority: Priority::Normal,
                kind: "chat".into(),
                voice: "Bella".into(),
                speed: 1.0,
                created_at: 0,
            };

            let samples = core.synthesize_item(&item).await.unwrap();
            let elapsed = t0.elapsed();
            let duration_ms = wav::duration_ms(samples.len(), kittentts_rs::SAMPLE_RATE);

            println!(
                "[{label}]\n  Input:         {input}\n  Cleaned:       {cleaned}\n  UK Normalized: {uk_normalized}\n  IPA:           {ipa}\n  Audio:         {} samples ({duration_ms} ms)\n  Latency:       {:?}",
                samples.len(),
                elapsed
            );

            assert!(!cleaned.contains('['), "Bracketed emotes must be stripped");
            for expected_uk in expected_uk_substrings {
                assert!(
                    uk_normalized.to_lowercase().contains(expected_uk),
                    "Case '{label}' missing expected UK phonetic '{expected_uk}' in '{uk_normalized}'"
                );
            }
            for expected_ipa in expected_ipa_substrings {
                assert!(
                    ipa.contains(expected_ipa),
                    "Case '{label}' missing expected IPA '{expected_ipa}' in '{ipa}'"
                );
            }

            let min_expected_ms = (uk_normalized.chars().count() as u64 * 35).max(1000);
            assert!(
                duration_ms >= min_expected_ms,
                "Audio duration ({duration_ms} ms) too short for full sentence ({min_expected_ms} ms expected)"
            );
            assert!(
                elapsed.as_millis() < 500,
                "Single-pass synthesis took too long: {:?}",
                elapsed
            );
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn persists_and_clamps_volume_and_serializes_waiting_status() {
        let (path, dir) = temp_config("volume");
        let core = Core::new(path.clone(), Some(dir.join("missing-model")), true).unwrap();
        assert!((core.state().settings.volume - 1.0).abs() < f32::EPSILON);

        let mut settings = core.settings();
        settings.volume = 0.42;
        core.update_settings(settings).unwrap();
        assert!((core.state().settings.volume - 0.42).abs() < 1e-6);

        let persisted = PersistedConfig::load(&path);
        assert!((persisted.volume - 0.42).abs() < 1e-6);
        assert!((persisted.settings.volume - 0.42).abs() < 1e-6);

        let waiting_json = serde_json::to_string(&ConnStatus::WaitingForStream).unwrap();
        assert_eq!(waiting_json, "\"waiting\"");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn audience_filter_truth_table() {
        let regular = ChatAuthorRoles::default();
        let follower = ChatAuthorRoles {
            is_follower: true,
            ..Default::default()
        };
        let subscriber = ChatAuthorRoles {
            is_subscriber: true,
            ..Default::default()
        };
        let both_roles = ChatAuthorRoles {
            is_follower: true,
            is_subscriber: true,
            ..Default::default()
        };
        let moderator = ChatAuthorRoles {
            is_moderator: true,
            ..Default::default()
        };
        let anchor = ChatAuthorRoles {
            is_anchor: true,
            ..Default::default()
        };

        let mut session_followers = HashSet::new();
        session_followers.insert("u:new_follower".to_string());
        let mut session_subscribers = HashSet::new();
        session_subscribers.insert("u:new_sub".to_string());

        let no_keys: Vec<String> = Vec::new();
        let new_follower_keys = vec!["u:new_follower".to_string()];
        let new_sub_keys = vec!["u:new_sub".to_string()];

        // (false, false) -> everyone passes
        for roles in [regular, follower, subscriber, both_roles, moderator, anchor] {
            assert!(should_allow_chat_audience(
                false,
                false,
                roles,
                &no_keys,
                &session_followers,
                &session_subscribers,
            ));
        }

        // (true, false) -> only followers (+ session followers, mod, anchor)
        assert!(!should_allow_chat_audience(
            true,
            false,
            regular,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(!should_allow_chat_audience(
            true,
            false,
            subscriber,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            false,
            follower,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            false,
            regular,
            &new_follower_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            false,
            moderator,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            false,
            anchor,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));

        // (false, true) -> only paid subscribers (+ session subscribers, mod, anchor)
        assert!(!should_allow_chat_audience(
            false,
            true,
            regular,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(!should_allow_chat_audience(
            false,
            true,
            follower,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            false,
            true,
            subscriber,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            false,
            true,
            regular,
            &new_sub_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            false,
            true,
            moderator,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            false,
            true,
            anchor,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));

        // (true, true) -> follower OR paid subscriber (+ mod, anchor); regular blocked
        assert!(!should_allow_chat_audience(
            true,
            true,
            regular,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            true,
            follower,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            true,
            subscriber,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            true,
            both_roles,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            true,
            moderator,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
        assert!(should_allow_chat_audience(
            true,
            true,
            anchor,
            &no_keys,
            &session_followers,
            &session_subscribers,
        ));
    }

    #[test]
    fn like_milestone_tracker_edge_cases() {
        // 1. Mid-stream join at 3420 likes does not fire retroactive alerts
        let every_cfg = LikeTrackerConfig {
            enabled: true,
            mode: LikeAlertMode::Every,
            milestones: vec![500, 1000, 2000, 5000],
            every_step: 500,
        };
        let mut tracker = LikeMilestoneTracker::new();
        assert_eq!(tracker.observe(3420, &every_cfg), None);
        assert_eq!(tracker.high_water_mark(), Some(3420));
        assert_eq!(tracker.next_target(), Some(3500));
        assert_eq!(tracker.observe(3499, &every_cfg), None);
        assert_eq!(tracker.observe(3512, &every_cfg), Some(3500));
        assert_eq!(tracker.next_target(), Some(4000));

        let milestones_cfg = LikeTrackerConfig {
            enabled: true,
            mode: LikeAlertMode::Milestones,
            milestones: vec![500, 1000, 2000, 5000],
            every_step: 500,
        };
        let mut m_tracker = LikeMilestoneTracker::new();
        assert_eq!(m_tracker.observe(3420, &milestones_cfg), None);
        assert_eq!(m_tracker.next_target(), Some(5000));
        assert_eq!(m_tracker.observe(5010, &milestones_cfg), Some(5000));
        assert_eq!(m_tracker.next_target(), None);

        // 2. Batch jump (492 -> 507) triggers milestone 500 exactly once
        let mut batch_tracker = LikeMilestoneTracker::new();
        assert_eq!(batch_tracker.observe(492, &every_cfg), None);
        assert_eq!(batch_tracker.observe(507, &every_cfg), Some(500));
        // 3. Out-of-order packet (507 -> 499 -> 510) does not re-trigger 500
        assert_eq!(batch_tracker.observe(499, &every_cfg), None);
        assert_eq!(batch_tracker.observe(510, &every_cfg), None);

        // 4. Large burst (490 -> 1540 with Every(500)) coalesces to 1500 once, next target 2000
        let mut burst_tracker = LikeMilestoneTracker::new();
        assert_eq!(burst_tracker.observe(490, &every_cfg), None);
        assert_eq!(burst_tracker.observe(1540, &every_cfg), Some(1500));
        assert_eq!(burst_tracker.next_target(), Some(2000));
        assert_eq!(burst_tracker.observe(1999, &every_cfg), None);
        assert_eq!(burst_tracker.observe(2005, &every_cfg), Some(2000));

        // 5. Live config change mid-stream does not spam already-passed milestones
        let mut live_cfg_tracker = LikeMilestoneTracker::new();
        assert_eq!(live_cfg_tracker.observe(1200, &milestones_cfg), None);
        let updated_cfg = LikeTrackerConfig {
            enabled: true,
            mode: LikeAlertMode::Milestones,
            milestones: vec![100, 500, 800, 1000, 1500, 2500],
            every_step: 300,
        };
        live_cfg_tracker.sync_config(&updated_cfg);
        assert_eq!(live_cfg_tracker.next_target(), Some(1500));
        assert_eq!(live_cfg_tracker.observe(1250, &updated_cfg), None);
        assert_eq!(live_cfg_tracker.observe(1501, &updated_cfg), Some(1500));

        // Reset clears high water mark
        live_cfg_tracker.reset();
        assert_eq!(live_cfg_tracker.high_water_mark(), None);
        assert_eq!(live_cfg_tracker.next_target(), None);
    }

    #[test]
    fn core_handles_live_audience_filter_and_high_priority_like_alerts() {
        let (path, dir) = temp_config("audience-and-likes");
        let core = Core::new(path, Some(dir.join("missing-model")), true).unwrap();

        let mut settings = core.settings();
        settings.cooldown_secs = 0;
        settings.chat_only_followers = true;
        settings.chat_only_subscribers = false;
        settings.like_alerts_enabled = true;
        settings.like_alert_mode = LikeAlertMode::Every;
        settings.like_every_step = 500;
        settings.like_alert_template = "Stream reached {likes} likes!".into();
        core.update_settings(settings).unwrap();

        // Non-follower chat is blocked
        core.handle_live_event(LiveEvent::Chat {
            timestamp: 1,
            msg_id: None,
            user: LiveUser {
                user_id: "10".into(),
                unique_id: "viewer10".into(),
                nickname: "Viewer10".into(),
                ..Default::default()
            },
            comment: "hello world".into(),
            emotes: vec![],
            is_follower: false,
            is_subscriber: false,
            is_moderator: false,
            is_anchor: false,
        });
        assert_eq!(core.state().queue.items.len(), 0);
        assert_eq!(core.state().stats.filtered, 1);

        // User follows live -> cached immediately -> subsequent chat passes
        core.handle_live_event(LiveEvent::Follow {
            timestamp: 2,
            msg_id: None,
            user: LiveUser {
                user_id: "10".into(),
                unique_id: "viewer10".into(),
                nickname: "Viewer10".into(),
                ..Default::default()
            },
        });
        core.handle_live_event(LiveEvent::Chat {
            timestamp: 3,
            msg_id: None,
            user: LiveUser {
                user_id: "10".into(),
                unique_id: "viewer10".into(),
                nickname: "Viewer10".into(),
                ..Default::default()
            },
            comment: "now following".into(),
            emotes: vec![],
            is_follower: false,
            is_subscriber: false,
            is_moderator: false,
            is_anchor: false,
        });
        assert_eq!(core.state().queue.items.len(), 1);
        assert_eq!(core.state().queue.items[0].kind, "chat");

        // Gifts are NOT blocked even when audience filter is active
        core.handle_live_event(LiveEvent::Gift {
            timestamp: 4,
            msg_id: None,
            user: LiveUser {
                user_id: "99".into(),
                unique_id: "stranger".into(),
                nickname: "Stranger".into(),
                ..Default::default()
            },
            gift_id: 1,
            gift_name: "Rose".into(),
            gift_image_url: String::new(),
            diamond_count: 5,
            repeat_count: 1,
            streaking: false,
            total_diamonds: 5,
            group_id: "g1".into(),
            receiver: None,
        });
        assert_eq!(core.state().queue.items.len(), 2);

        // Like events: seed at 990 (no alert), then jump to 1007 -> high-priority "1000" alert!
        core.handle_live_event(LiveEvent::Like {
            timestamp: 5,
            msg_id: None,
            user: LiveUser::default(),
            like_count: 5,
            total_like_count: 990,
        });
        assert_eq!(core.state().queue.items.len(), 2);

        core.handle_live_event(LiveEvent::Like {
            timestamp: 6,
            msg_id: None,
            user: LiveUser::default(),
            like_count: 17,
            total_like_count: 1007,
        });
        let queue_items = core.state().queue.items;
        assert_eq!(queue_items.len(), 3);
        let like_item = queue_items.iter().find(|i| i.kind == "like").unwrap();
        assert_eq!(like_item.priority, Priority::High);
        assert_eq!(like_item.text, "Stream reached 1000 likes!");
        assert_eq!(like_item.raw, "1000 likes");

        // Disconnect clears session caches and resets like tracker
        core.disconnect();
        assert!(core.audience_session.lock().unwrap().followers.is_empty());
        assert_eq!(core.like_tracker.lock().unwrap().high_water_mark(), None);

        let _ = std::fs::remove_dir_all(dir);
    }
}

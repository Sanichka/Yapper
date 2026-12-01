import "./style.css";
import { detectInitialUiLang, I18N, saveUiLang, type UiLang } from "./i18n";
import { Player } from "./player";
import { Transport } from "./transport";
import type {
  ActivityEvent,
  AppConfig,
  AppStateDto,
  ConnStatus,
  LikeAlertMode,
  ModelProgressEvent,
  ServerEvent,
  TtsSettings,
} from "./types";

const FALLBACK_VOICES = [
  "Bella",
  "Jasper",
  "Luna",
  "Bruno",
  "Rosie",
  "Hugo",
  "Kiki",
  "Leo",
];

const UKRAINIAN_VOICES = ["uk-UA-PolinaNeural", "uk-UA-OstapNeural"];
const LANGUAGE_AUTO = "auto";
const LANGUAGE_UK = "uk";

interface FeedEntry extends ActivityEvent {
  at: number;
}

const transport = new Transport();
const player = new Player();

let uiLang: UiLang = detectInitialUiLang();
let state: AppStateDto | null = null;
let feed: FeedEntry[] = [];
let feedFilter: "all" | "chat" | "gift" = "all";
let settingsDirty = false;
let settingsRevision = 0;
let saveTimer: number | undefined;
let saving = false;
let appConfigDirty = false;
let appConfigRevision = 0;
let appConfigTimer: number | undefined;
let savingAppConfig = false;
let playing: { id: number; durationMs: number } | null = null;
let currentSeq: number | null = null;
let lastStatus: ConnStatus | null = null;
let toastTimer: number | undefined;
let copyFeedbackTimer: number | undefined;
let lanUrlCopied = false;
const downloadingModels: Record<string, ModelProgressEvent> = {};
let modelsExpanded = false;
let switchingModelId: string | null = null;
let deletingModelId: string | null = null;

function t() {
  return I18N[uiLang];
}

const root = document.querySelector<HTMLDivElement>("#app");
if (!root) throw new Error("missing #app");
root.innerHTML = shell();

const $ = <T extends HTMLElement>(selector: string): T =>
  document.querySelector(selector) as T;

bind();
applyUiLanguageTexts();
void boot();

async function boot(): Promise<void> {
  try {
    await transport.start(onEvent);
  } catch (error) {
    toast(`Could not subscribe to events: ${message(error)}`, "error");
  }
  try {
    const initial = await transport.fetchState();
    applyState(initial);
    if (initial.nativeAudio) {
      void transport
        .call("request_notification_permission")
        .catch(() => undefined);
    }
  } catch (error) {
    toast(`Could not reach the Yapper backend: ${message(error)}`, "error");
  }
}

function setUiLanguage(nextLang: UiLang): void {
  if (uiLang === nextLang) return;
  uiLang = nextLang;
  saveUiLang(uiLang);
  document.documentElement.lang = uiLang;
  applyUiLanguageTexts();
  render();
}

function applyUiLanguageTexts(): void {
  const tr = t();
  document.documentElement.lang = uiLang;

  $("#brand-sub").textContent = tr.brandSub;
  $<HTMLButtonElement>("#ui-lang-en").classList.toggle("is-active", uiLang === "en");
  $<HTMLButtonElement>("#ui-lang-uk").classList.toggle("is-active", uiLang === "uk");
  const uiSelect = document.querySelector<HTMLSelectElement>("#ui-language");
  if (uiSelect && uiSelect.value !== uiLang) {
    uiSelect.value = uiLang;
  }

  // Connect card
  $("#connect-title").textContent = tr.connect.title;
  $("#connect-anon-hint").textContent = tr.connect.anonHint;
  const userInp = $<HTMLInputElement>("#username");
  userInp.placeholder = tr.connect.placeholder;
  userInp.setAttribute("aria-label", tr.connect.ariaUsername);

  // Voice card
  $("#voice-title").textContent = tr.voice.title;
  $("#spoken-language-label").textContent = tr.voice.spokenLanguage;
  const langSelect = $<HTMLSelectElement>("#language");
  const optAuto = langSelect.querySelector<HTMLOptionElement>('option[value="auto"]');
  const optUk = langSelect.querySelector<HTMLOptionElement>('option[value="uk"]');
  const optEn = langSelect.querySelector<HTMLOptionElement>('option[value="en"]');
  if (optAuto) optAuto.textContent = tr.voice.langAuto;
  if (optUk) optUk.textContent = tr.voice.langUk;
  if (optEn) optEn.textContent = tr.voice.langEn;

  $("#voice-select-label").textContent = tr.voice.voiceLabel;
  $("#speed-label-text").textContent = tr.voice.speedLabel;
  $("#volume-label-text").textContent = tr.voice.volumeLabel;
  $("#models-title-text").textContent = tr.voice.localModelsTitle;
  $("#mock-warning-title").textContent = tr.voice.mockWarningTitle;
  $("#mock-warning-body").textContent = tr.voice.mockWarningBody;
  $<HTMLInputElement>("#test-text").placeholder = tr.voice.testPlaceholder;
  $("#speak-btn").textContent = tr.voice.btnSpeak;

  // Filters card
  $("#filters-title").textContent = tr.filters.title;
  if (!settingsDirty && !saving) {
    $("#save-hint").textContent = tr.saveState.saved;
  }
  $("#chat-template-label").textContent = tr.filters.chatTemplate;
  $("#chat-placeholders-label").textContent = tr.filters.placeholders;
  $("#gift-template-label").textContent = tr.filters.giftTemplate;
  $("#gift-placeholders-label").textContent = tr.filters.placeholders;
  $("#max-chars-label").textContent = tr.filters.maxChars;
  $("#cooldown-label").textContent = tr.filters.cooldown;
  $("#read-gifts-label").textContent = tr.filters.readGifts;
  $("#transliterate-label").textContent = tr.filters.transliterate;
  $("#min-gift-label").textContent = tr.filters.minGiftDiamonds;
  $("#blacklist-label").textContent = tr.filters.blacklist;
  $<HTMLTextAreaElement>("#blacklist").placeholder = tr.filters.blacklistPlaceholder;

  // Audience filter & like alerts
  $("#audience-filter-title").textContent = tr.filters.audienceTitle;
  $("#chat-only-followers-label").textContent = tr.filters.chatOnlyFollowers;
  $("#chat-only-subscribers-label").textContent = tr.filters.chatOnlySubscribers;
  updateAudienceFilterHint();

  $("#like-alerts-title").textContent = tr.filters.likeAlertsTitle;
  $("#like-alerts-enabled-label").textContent = tr.filters.likeAlertsEnabled;
  $("#like-alert-mode-label").textContent = tr.filters.likeAlertMode;
  const likeModeSelect = $<HTMLSelectElement>("#like-alert-mode");
  const optMilestones = likeModeSelect.querySelector<HTMLOptionElement>(
    'option[value="milestones"]',
  );
  const optEvery = likeModeSelect.querySelector<HTMLOptionElement>(
    'option[value="every"]',
  );
  if (optMilestones) optMilestones.textContent = tr.filters.likeModeMilestones;
  if (optEvery) optEvery.textContent = tr.filters.likeModeEvery;
  $("#like-milestones-label").textContent = tr.filters.likeMilestonesLabel;
  $<HTMLInputElement>("#like-milestones").placeholder =
    tr.filters.likeMilestonesPlaceholder;
  $("#like-every-step-label").textContent = tr.filters.likeEveryStepLabel;
  $("#like-template-label").textContent = tr.filters.likeTemplateLabel;
  $("#like-placeholders-label").textContent = tr.filters.placeholders;
  $<HTMLInputElement>("#like-alert-template").placeholder =
    tr.filters.likeTemplatePlaceholder;
  updateLikeAlertControls();

  // App settings card
  $("#app-settings-title").textContent = tr.appSettings.title;
  if (!appConfigDirty && !savingAppConfig) {
    $("#app-save-hint").textContent = tr.saveState.saved;
  }
  $("#ui-language-label").textContent = tr.appSettings.uiLanguage;
  $("#queue-capacity-label").textContent = tr.appSettings.queueCapacity;
  $("#server-port-label").textContent = tr.appSettings.serverPort;
  $("#auto-connect-label").textContent = tr.appSettings.autoConnect;
  $("#lan-enabled-label").textContent = tr.appSettings.enableLan;
  $("#lan-url-label").textContent = tr.appSettings.lanUrlLabel;
  $("#lan-copy-badge").textContent = lanUrlCopied
    ? tr.appSettings.copied
    : tr.appSettings.clickToCopy;

  // Right column cards
  $("#now-title").textContent = tr.now.title;
  $("#skip-btn").textContent = tr.now.skip;
  $("#queue-title-text").textContent = tr.queue.title;
  $("#clear-btn").textContent = tr.queue.clear;
  $("#activity-title").textContent = tr.activity.title;
  $("#filter-all-btn").textContent = tr.activity.all;
  $("#filter-chat-btn").textContent = tr.activity.chat;
  $("#filter-gift-btn").textContent = tr.activity.gifts;

  // Statusbar & audio banner
  $("#stat-received-label").textContent = tr.stats.received;
  $("#stat-spoken-label").textContent = tr.stats.spoken;
  $("#stat-filtered-label").textContent = tr.stats.filtered;
  $("#stat-dropped-label").textContent = tr.stats.dropped;
  $("#audio-banner").textContent = tr.audioBanner;

  // Force voice dropdown option labels to refresh for current language
  const voiceSelect = $<HTMLSelectElement>("#voice");
  voiceSelect.dataset.signature = "";
}

async function copyLanUrl(urlToCopy?: string): Promise<void> {
  const tr = t();
  const url =
    urlToCopy ||
    state?.config.lanUrl ||
    `http://127.0.0.1:${state?.config.serverPort ?? 8787}`;

  let ok = false;
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(url);
      ok = true;
    }
  } catch {
    ok = false;
  }

  if (!ok) {
    try {
      const ta = document.createElement("textarea");
      ta.value = url;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      ok = document.execCommand("copy");
      document.body.removeChild(ta);
    } catch {
      ok = false;
    }
  }

  if (ok) {
    lanUrlCopied = true;
    const box = $("#lan-url-box");
    const badge = $("#lan-copy-badge");
    if (box) box.classList.add("is-copied");
    if (badge) badge.textContent = tr.appSettings.copied;
    toast(tr.appSettings.copiedToast(url));
    if (copyFeedbackTimer) window.clearTimeout(copyFeedbackTimer);
    copyFeedbackTimer = window.setTimeout(() => {
      lanUrlCopied = false;
      if (box) box.classList.remove("is-copied");
      if (badge) badge.textContent = t().appSettings.clickToCopy;
    }, 2200);
  }
}

function onEvent(event: ServerEvent): void {
  const tr = t();
  switch (event.type) {
    case "state":
      applyState(event.state);
      break;
    case "utterance":
      if (state?.nativeAudio) {
        currentSeq = event.seq;
        playing = { id: event.item.id, durationMs: event.durationMs };
        renderNow();
      } else {
        void playUtterance(event.seq, event.wav, event.item.id, event.durationMs);
      }
      break;
    case "activity":
      feed.unshift({ ...event, at: Date.now() });
      if (feed.length > 150) feed.length = 150;
      if (matchesFilter(event)) renderActivity();
      break;
    case "log":
      if (event.level === "error") {
        toast(event.message, "error");
      } else {
        console.info("[yapper]", event.message);
      }
      break;
    case "modelProgress":
      downloadingModels[event.modelId] = { ...event };
      if (event.status === "complete") {
        toast(tr.toasts.modelReady(event.modelId));
        delete downloadingModels[event.modelId];
      } else if (event.status === "error") {
        toast(tr.toasts.downloadFailed(event.message || "Unknown error"), "error");
        delete downloadingModels[event.modelId];
      }
      renderModels();
      break;
  }
}

function applyState(next: AppStateDto): void {
  const tr = t();
  const previous = state;
  state = next;

  if (next.nativeAudio && !next.queue.active && playing) {
    playing = null;
    currentSeq = null;
  }

  if (
    previous &&
    previous.connection.status !== next.connection.status &&
    lastStatus !== next.connection.status
  ) {
    lastStatus = next.connection.status;
    if (next.connection.status === "live") {
      toast(tr.connect.connectedToast(next.connection.username));
    } else if (next.connection.status === "waiting") {
      toast(
        next.connection.error ??
          tr.connect.waitingDefault(next.connection.username),
      );
    } else if (next.connection.status === "error") {
      toast(next.connection.error ?? tr.connect.connectionFailedToast, "error");
    } else if (next.connection.status === "offline") {
      toast(next.connection.error ?? tr.connect.liveEndedToast);
    }
  }
  render();
}

async function playUtterance(
  seq: number,
  wav: string,
  itemId: number,
  durationMs: number,
): Promise<void> {
  if (currentSeq !== null) {
    void transport.call("ack", { seq: currentSeq }).catch(() => undefined);
  }
  currentSeq = seq;
  playing = { id: itemId, durationMs };
  renderNow();

  try {
    await player.play(wav, () => {
      if (currentSeq === seq) {
        currentSeq = null;
        playing = null;
      }
      void transport.call("ack", { seq }).catch(() => undefined);
      renderNow();
    });
    if (player.suspended) showAudioBanner();
  } catch (error) {
    toast(`Audio playback failed: ${message(error)}`, "error");
    if (currentSeq === seq) {
      currentSeq = null;
      playing = null;
    }
    void transport.call("ack", { seq }).catch(() => undefined);
    renderNow();
  }
}

function render(): void {
  if (!state) return;
  renderStatus();
  renderConnection();
  renderVoice();
  renderSettings(false);
  renderAppSettings(false);
  renderNow();
  renderQueue();
  renderStats();
  renderActivity();
}

function renderStatus(): void {
  if (!state) return;
  const tr = t();
  const pill = $("#status-pill");
  const status = state.connection.status;
  pill.className = `status-pill status-${status}`;
  pill.innerHTML = `<i></i><span>${esc(tr.status[status])}</span>`;
  const lanActive = state.serverMode || state.config.lanEnabled !== false;
  const badge = $("#server-badge");
  badge.classList.toggle("hidden", !lanActive);
  if (state.config.lanUrl) {
    badge.textContent = `LAN · ${state.config.lanUrl.replace(/^https?:\/\//, "")}`;
    badge.title = tr.lanTooltip(state.config.lanUrl);
  } else {
    badge.textContent = tr.lanServer;
  }
}

function renderConnection(): void {
  if (!state) return;
  const tr = t();
  const { connection } = state;
  const input = $<HTMLInputElement>("#username");
  const button = $<HTMLButtonElement>("#connect-btn");
  const busy = connection.status === "connecting";
  const connected =
    connection.status === "live" ||
    connection.status === "waiting" ||
    connection.status === "reconnecting" ||
    connection.status === "offline" ||
    connection.status === "error";

  if (document.activeElement !== input) {
    if (!input.value && connection.username) input.value = connection.username;
  }
  input.disabled =
    busy || connection.status === "live" || connection.status === "waiting";
  button.disabled = busy;
  button.textContent = busy
    ? tr.connect.btnCancel
    : connected
      ? tr.connect.btnDisconnect
      : tr.connect.btnConnect;
  button.classList.toggle("btn-primary", !connected);
  button.classList.toggle("btn-danger", connected);
  button.classList.toggle("btn-busy", busy);

  const meta = $("#connect-meta");
  if (connection.room) {
    const room = connection.room;
    const viewers = formatNumber(room.viewerCount);
    const owner = room.owner?.nickname || room.owner?.uniqueId || "";
    meta.innerHTML = `
      <div class="room">
        <div class="room-top">
          <span class="room-dot"></span>
          <span class="room-owner">${esc(owner)}</span>
          <span class="room-viewers">${esc(tr.connect.watching(viewers))}</span>
        </div>
        <div class="room-title">${esc(room.title || tr.connect.untitledLive)}</div>
      </div>`;
  } else if (connection.status === "waiting") {
    meta.innerHTML = `
      <div class="waiting-status">
        <span class="waiting-dot"></span>
        <span>${esc(
          connection.error ?? tr.connect.waitingDefault(connection.username),
        )} <b>${esc(tr.connect.checkingEvery5s)}</b></span>
      </div>`;
  } else if (connection.status === "error" || connection.status === "reconnecting") {
    meta.innerHTML = `<p class="connect-error">${esc(
      connection.error ?? tr.connect.connectionLost,
    )}</p>`;
  } else if (connection.status === "offline") {
    meta.innerHTML = `<p class="connect-error">${esc(
      connection.error ?? tr.connect.streamerOffline,
    )}</p>`;
  } else if (connection.status === "connecting") {
    meta.innerHTML = `<p class="hint">${esc(
      tr.connect.lookingUp(connection.username),
    )}</p>`;
  } else if (connection.status === "live") {
    meta.innerHTML = `<p class="hint">${esc(
      tr.connect.listeningTo(connection.username),
    )}</p>`;
  } else {
    meta.innerHTML = `<p class="hint">${esc(tr.connect.idleHint)}</p>`;
  }
}

function renderVoice(): void {
  if (!state) return;
  const tr = t();
  const language =
    settingsDirty
      ? ($<HTMLSelectElement>("#language").value as string)
      : state.settings.language;

  const engine = language === LANGUAGE_UK ? state.edgeEngine : state.engine;
  const badge = $("#engine-badge");
  const label = engine.kind === "onnx" ? "ONNX" : engine.kind === "edge" ? "EDGE" : "MOCK";
  const badgeClass =
    engine.kind === "onnx"
      ? "badge-mint"
      : engine.kind === "edge"
        ? "badge-blue"
        : "badge-amber";
  badge.textContent = label;
  badge.className = `badge ${badgeClass}`;
  badge.title = engine.model;

  $("#engine-line").textContent =
    engine.kind === "onnx"
      ? `${engine.model} · ${engine.sampleRate / 1000} kHz · ${tr.voice.threads(engine.threads)}`
      : engine.kind === "edge"
        ? `${engine.model} · ${engine.sampleRate / 1000} kHz`
        : tr.voice.mockEngineLine;

  const note = $("#engine-note");
  if (state.engineNote && language !== LANGUAGE_UK) {
    note.textContent = state.engineNote;
    note.classList.remove("hidden");
  } else {
    note.classList.add("hidden");
  }

  const langNote = $("#language-note");
  if (language === LANGUAGE_UK) {
    langNote.textContent = tr.voice.ukNote;
    langNote.classList.remove("hidden");
  } else if (language === LANGUAGE_AUTO) {
    langNote.textContent = tr.voice.autoNote;
    langNote.classList.remove("hidden");
  } else {
    langNote.classList.add("hidden");
  }

  const select = $<HTMLSelectElement>("#voice");
  const englishVoices = state.engine.voices.filter(
    (v) => !v.startsWith("uk-UA-"),
  );
  const voices =
    language === LANGUAGE_UK
      ? UKRAINIAN_VOICES.slice()
      : (englishVoices.length ? englishVoices : FALLBACK_VOICES).slice();
  const signature = `${uiLang}|${language}|${voices.join("|")}`;
  if (select.dataset.signature !== signature) {
    select.innerHTML = voices
      .map(
        (voice) =>
          `<option value="${esc(voice)}">${esc(displayVoice(voice))}</option>`,
      )
      .join("");
    select.dataset.signature = signature;
  }
  if (!settingsDirty && document.activeElement !== select) {
    if (voices.includes(state.settings.voice)) {
      select.value = state.settings.voice;
    } else {
      select.value = voices[0];
    }
  } else if (!voices.includes(select.value)) {
    select.value = voices[0];
  }

  const speed = $<HTMLInputElement>("#speed");
  if (document.activeElement !== speed && !settingsDirty) {
    speed.value = state.settings.speed.toFixed(2);
  }
  $("#speed-value").textContent = `${Number(
    settingsDirty ? speed.value : state.settings.speed,
  ).toFixed(2)}×`;

  const volume = $<HTMLInputElement>("#volume");
  const savedVolume = Number.isFinite(state.settings.volume)
    ? clamp(state.settings.volume, 0, 1)
    : 1;
  if (document.activeElement !== volume && !settingsDirty) {
    volume.value = savedVolume.toFixed(2);
  }
  const activeVolume = clamp(
    Number(settingsDirty ? volume.value : savedVolume),
    0,
    1,
  );
  $("#volume-value").textContent = `${Math.round(activeVolume * 100)}%`;
  player.setVolume(activeVolume);
  renderModels();
}

function renderModels(): void {
  if (!state) return;
  const tr = t();
  const list = $("#models-list");
  const section = $("#models-section");
  const summaryBadge = $("#models-summary-badge");
  const warningBanner = $("#models-warning-banner");
  const toggleBtn = $<HTMLButtonElement>("#models-toggle-btn");
  const toggleText = $("#models-toggle-text");

  const language =
    settingsDirty
      ? ($<HTMLSelectElement>("#language").value as string)
      : state.settings.language;

  const isLocalSupported = language !== LANGUAGE_UK;
  section.classList.toggle("hidden", !isLocalSupported);
  if (!isLocalSupported) return;

  const models = state.models || [];
  const installedCount = models.filter((m) => m.installed).length;
  const isMock = state.engine.kind === "mock";
  const activeModel = models.find((m) => m.active);

  if (isMock && !modelsExpanded && toggleBtn.dataset.manuallyToggled !== "true") {
    modelsExpanded = true;
  }

  summaryBadge.textContent = activeModel
    ? activeModel.name
    : tr.voice.installedCount(installedCount, models.length);
  summaryBadge.className = `badge ${activeModel ? "badge-mint" : isMock ? "badge-amber" : "badge-muted"}`;

  warningBanner.classList.toggle("hidden", !isMock);
  list.classList.toggle("hidden", !modelsExpanded);
  toggleBtn.classList.toggle("active", modelsExpanded);
  toggleText.textContent = modelsExpanded ? tr.voice.hide : tr.voice.manage;

  if (!modelsExpanded) return;

  list.innerHTML = models
    .map((m) => {
      const dl = downloadingModels[m.id];
      const isDownloading = !!dl;
      const isSwitching = switchingModelId === m.id;
      const isDeleting = deletingModelId === m.id;

      let statusBadge = "";
      if (m.active) {
        statusBadge = `<span class="badge badge-mint">${esc(tr.voice.badgeActive)}</span>`;
      } else if (m.installed) {
        const sizeStr = m.diskSizeBytes
          ? `${(m.diskSizeBytes / (1024 * 1024)).toFixed(0)} MB`
          : `${m.approxSizeMb} MB`;
        statusBadge = `<span class="badge badge-muted">${esc(tr.voice.badgeInstalled(sizeStr))}</span>`;
      } else {
        statusBadge = `<span class="badge badge-muted">${m.approxSizeMb} MB</span>`;
      }

      let actionsHtml = "";
      if (isDownloading) {
        actionsHtml = `
          <div class="model-progress">
            <div class="model-progress-header">
              <span class="model-progress-file">${esc(dl?.currentFile || tr.voice.downloadingFile)}</span>
              <span class="model-progress-percent">${(dl?.percent ?? 0).toFixed(0)}%</span>
            </div>
            <div class="progress-bar-track">
              <div class="progress-bar-fill" style="width: ${dl?.percent ?? 0}%"></div>
            </div>
            <span class="model-progress-msg">${esc(dl?.message || tr.voice.downloadingMsg)}</span>
          </div>`;
      } else if (m.active) {
        actionsHtml = `<span class="model-status-text">${esc(tr.voice.activeVoiceEngine)}</span>`;
      } else if (m.installed) {
        actionsHtml = `
          <div class="model-actions">
            <button class="btn btn-sm btn-primary model-activate-btn" data-id="${esc(m.id)}" ${isSwitching ? "disabled" : ""}>
              ${esc(isSwitching ? tr.voice.btnSwitching : tr.voice.btnUse)}
            </button>
            <button class="btn btn-sm btn-ghost btn-danger-ghost model-delete-btn" data-id="${esc(m.id)}" ${isDeleting ? "disabled" : ""}>
              ${esc(isDeleting ? "…" : tr.voice.btnDelete)}
            </button>
          </div>`;
      } else {
        actionsHtml = `
          <div class="model-actions">
            <button class="btn btn-sm btn-primary model-download-btn" data-id="${esc(m.id)}">
              ${esc(tr.voice.btnDownload(m.approxSizeMb))}
            </button>
          </div>`;
      }

      return `
        <div class="model-card ${m.active ? "model-card-active" : ""}">
          <div class="model-card-head">
            <div class="model-title-row">
              <span class="model-name">${esc(m.name)}</span>
              ${statusBadge}
            </div>
            <p class="model-desc">${esc(m.description)}</p>
          </div>
          <div class="model-card-body">
            ${actionsHtml}
          </div>
        </div>`;
    })
    .join("");

  list.querySelectorAll<HTMLButtonElement>(".model-download-btn").forEach((btn) => {
    btn.onclick = (e) => {
      e.stopPropagation();
      const id = btn.dataset.id;
      if (id) void downloadModel(id);
    };
  });

  list.querySelectorAll<HTMLButtonElement>(".model-activate-btn").forEach((btn) => {
    btn.onclick = (e) => {
      e.stopPropagation();
      const id = btn.dataset.id;
      if (id) void switchModel(id);
    };
  });

  list.querySelectorAll<HTMLButtonElement>(".model-delete-btn").forEach((btn) => {
    btn.onclick = (e) => {
      e.stopPropagation();
      const id = btn.dataset.id;
      if (id && confirm(tr.voice.confirmDelete(id))) {
        void deleteModel(id);
      }
    };
  });
}

async function downloadModel(modelId: string): Promise<void> {
  const tr = t();
  downloadingModels[modelId] = {
    modelId,
    status: "downloading",
    percent: 0,
    downloadedBytes: 0,
    totalBytes: 0,
    currentFile: tr.voice.connectingDownload,
    message: tr.voice.startingDownload,
  };
  renderModels();
  try {
    toast(tr.toasts.downloading(modelId));
    await transport.call("download_model", { modelId });
  } catch (err) {
    delete downloadingModels[modelId];
    renderModels();
    toast(`Failed to download ${modelId}: ${message(err)}`, "error");
  }
}

async function switchModel(modelId: string): Promise<void> {
  const tr = t();
  switchingModelId = modelId;
  renderModels();
  try {
    const updated = await transport.call<AppStateDto>("switch_model", { modelId });
    if (updated) applyState(updated);
    toast(tr.toasts.activatedModel(modelId));
  } catch (err) {
    toast(`Failed to switch to ${modelId}: ${message(err)}`, "error");
  } finally {
    switchingModelId = null;
    renderModels();
  }
}

async function deleteModel(modelId: string): Promise<void> {
  const tr = t();
  deletingModelId = modelId;
  renderModels();
  try {
    const updated = await transport.call<AppStateDto>("delete_model", { modelId });
    if (updated) applyState(updated);
    toast(tr.toasts.deletedModel(modelId));
  } catch (err) {
    toast(`Failed to delete ${modelId}: ${message(err)}`, "error");
  } finally {
    deletingModelId = null;
    renderModels();
  }
}

function renderSettings(force: boolean): void {
  if (!state) return;
  if (settingsDirty && !force) return;
  const settings = state.settings;
  setValue("#language", settings.language);
  setValue("#template", settings.template);
  setValue("#gift-template", settings.giftTemplate);
  setValue("#max-len", String(settings.maxLen));
  setValue("#cooldown", String(settings.cooldownSecs));
  setValue("#min-gift", String(settings.minGiftDiamonds));
  setValue("#blacklist", settings.blacklist.join("\n"));
  $<HTMLInputElement>("#read-gifts").checked = settings.readGifts;
  $<HTMLInputElement>("#transliterate").checked = settings.transliterate;
  $<HTMLInputElement>("#chat-only-followers").checked = Boolean(
    settings.chatOnlyFollowers,
  );
  $<HTMLInputElement>("#chat-only-subscribers").checked = Boolean(
    settings.chatOnlySubscribers,
  );
  $<HTMLInputElement>("#like-alerts-enabled").checked = Boolean(
    settings.likeAlertsEnabled,
  );
  setValue("#like-alert-mode", settings.likeAlertMode === "every" ? "every" : "milestones");
  setValue(
    "#like-milestones",
    (settings.likeMilestones ?? [500, 1000, 2000, 5000, 10000]).join(", "),
  );
  setValue("#like-every-step", String(settings.likeEveryStep ?? 500));
  setValue(
    "#like-alert-template",
    settings.likeAlertTemplate ?? "{likes} likes on stream!",
  );
  updateAudienceFilterHint();
  updateLikeAlertControls();
  if (force) {
    $("#save-hint").textContent = t().saveState.saved;
  }
}

function renderAppSettings(force: boolean): void {
  if (!state) return;
  if (appConfigDirty && !force) return;
  const tr = t();
  setValue("#queue-capacity", String(state.config.queueCapacity));
  setValue("#server-port", String(state.config.serverPort));
  const autoConnect = $<HTMLInputElement>("#auto-connect");
  if (document.activeElement !== autoConnect) {
    autoConnect.checked = state.config.autoConnect;
  }
  const lanEnabled = $<HTMLInputElement>("#lan-enabled");
  const isLanEnabled = state.serverMode || state.config.lanEnabled !== false;
  if (lanEnabled && document.activeElement !== lanEnabled) {
    lanEnabled.checked = isLanEnabled;
    lanEnabled.disabled = state.serverMode;
  }
  const lanUrl =
    state.config.lanUrl || `http://127.0.0.1:${state.config.serverPort}`;
  const lanBox = $("#lan-url-box");
  const lanText = $("#lan-url-text");
  const copyBadge = $("#lan-copy-badge");
  if (lanBox && lanText) {
    lanBox.classList.toggle("hidden", !isLanEnabled);
    lanText.textContent = lanUrl;
    if (copyBadge) {
      copyBadge.textContent = lanUrlCopied
        ? tr.appSettings.copied
        : tr.appSettings.clickToCopy;
    }
  }
  $("#server-port-field").classList.toggle("hidden", !isLanEnabled);
  $("#app-settings-note").textContent = isLanEnabled
    ? tr.appSettings.lanNote(lanUrl)
    : tr.appSettings.defaultNote;
  if (force) {
    $("#app-save-hint").textContent = tr.saveState.saved;
  }
}

function renderNow(): void {
  if (!state) return;
  const tr = t();
  const active = state.queue.active;
  const eq = $("#eq");
  eq.classList.toggle("is-running", Boolean(active && !state.paused));
  eq.classList.toggle("is-idle", !active || state.paused);
  $("#pause-btn").textContent = state.paused ? tr.now.resume : tr.now.pause;
  $("#pause-btn").classList.toggle("is-active", state.paused);
  $<HTMLButtonElement>("#skip-btn").disabled = !active;

  const body = $("#now-body");
  if (!active) {
    playing = null;
    body.innerHTML = `
      <div class="now-empty">
        <div class="now-empty-mark"></div>
        <p>${esc(tr.now.emptyTitle)}</p>
        <span>${esc(tr.now.emptySub)}</span>
      </div>`;
    return;
  }

  const isPlaying = playing?.id === active.id;
  const progress = isPlaying
    ? `<div class="progress" aria-hidden="true"><span style="animation-duration:${Math.max(
        300,
        playing?.durationMs ?? 0,
      )}ms"></span></div>`
    : "";
  body.innerHTML = `
    <div class="now-meta">
      <span class="badge ${kindClass(active.kind)}">${esc(kindLabel(active.kind))}</span>
      <span class="now-user">${esc(active.user)}</span>
      <span class="now-voice">${esc(displayVoice(active.voice))} · ${active.speed.toFixed(
        2,
      )}×</span>
    </div>
    <p class="now-text">${esc(active.text)}</p>
    ${progress}`;
}

function renderQueue(): void {
  if (!state) return;
  const tr = t();
  const queue = state.queue;
  $("#queue-count").textContent = `${queue.items.length}/${queue.capacity}`;
  $<HTMLButtonElement>("#clear-btn").disabled = queue.items.length === 0;

  const list = $("#queue-list");
  if (queue.items.length === 0) {
    list.innerHTML = `<div class="empty">${esc(tr.queue.empty)}</div>`;
    return;
  }
  list.innerHTML = queue.items
    .map(
      (item, index) => `
      <div class="queue-row">
        <span class="queue-index">${String(index + 1).padStart(2, "0")}</span>
        <div class="queue-main">
          <div class="queue-top">
            <span class="queue-user">${esc(item.user)}</span>
            <span class="badge ${kindClass(item.kind)}">${esc(kindLabel(item.kind))}</span>
          </div>
          <p class="queue-text">${esc(item.text)}</p>
        </div>
      </div>`,
    )
    .join("");
}

function renderActivity(): void {
  const tr = t();
  const list = $("#activity-list");
  const entries = feed.filter(matchesFilter);
  if (entries.length === 0) {
    list.innerHTML = `<div class="empty">${esc(
      feed.length === 0 ? tr.activity.emptyWaiting : tr.activity.emptyFilter,
    )}</div>`;
    return;
  }
  list.innerHTML = entries
    .slice(0, 80)
    .map((entry) => {
      const reason =
        entry.reason && (entry.status === "filtered" || entry.status === "dropped")
          ? `<div class="feed-reason">${esc(entry.reason)}</div>`
          : "";
      const statusText =
        entry.status === "queued"
          ? tr.activity.statusQueued
          : entry.status === "filtered"
            ? tr.activity.statusFiltered
            : entry.status === "dropped"
              ? tr.activity.statusDropped
              : entry.status === "seen"
                ? tr.activity.statusSeen
                : entry.status;
      return `
      <div class="feed-row feed-${entry.status}">
        <div class="feed-top">
          <span class="badge ${kindClass(entry.kind)}">${esc(kindLabel(entry.kind))}</span>
          <span class="feed-user">${esc(entry.user)}</span>
          <span class="feed-status">${esc(statusText)}</span>
          <span class="feed-time">${esc(timeAgo(entry.at))}</span>
        </div>
        <p class="feed-text">${esc(entry.text)}</p>
        ${reason}
      </div>`;
    })
    .join("");
}

function renderStats(): void {
  if (!state) return;
  $("#stat-received").textContent = formatNumber(state.stats.received);
  $("#stat-spoken").textContent = formatNumber(state.stats.spoken);
  $("#stat-filtered").textContent = formatNumber(state.stats.filtered);
  $("#stat-dropped").textContent = formatNumber(state.stats.dropped);
  const dir = $("#data-dir");
  dir.textContent = state.dataDir;
  dir.title = state.dataDir;
}

function bind(): void {
  $("#ui-lang-en").addEventListener("click", () => setUiLanguage("en"));
  $("#ui-lang-uk").addEventListener("click", () => setUiLanguage("uk"));
  $("#ui-language").addEventListener("change", (e) => {
    const val = (e.target as HTMLSelectElement).value;
    setUiLanguage(val === "uk" ? "uk" : "en");
  });

  $("#lan-url-box").addEventListener("click", () => {
    void copyLanUrl();
  });

  $("#server-badge").addEventListener("click", () => {
    if (state?.config.lanUrl) {
      void copyLanUrl(state.config.lanUrl);
    }
  });

  $("#connect-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void toggleConnection();
  });

  $("#test-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void speakTest();
  });

  $("#models-toggle-btn").addEventListener("click", () => {
    modelsExpanded = !modelsExpanded;
    $<HTMLButtonElement>("#models-toggle-btn").dataset.manuallyToggled = "true";
    renderModels();
  });

  $("#pause-btn").addEventListener("click", () => {
    if (!state) return;
    player.stop();
    void command("set_paused", { paused: !state.paused });
  });

  $("#skip-btn").addEventListener("click", () => {
    player.stop();
    void command("skip");
  });

  $("#clear-btn").addEventListener("click", () => {
    void command("clear_queue");
  });

  $("#feed-filters").addEventListener("click", (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>(
      "button[data-filter]",
    );
    if (!button) return;
    feedFilter = (button.dataset.filter as typeof feedFilter) ?? "all";
    document
      .querySelectorAll<HTMLButtonElement>("#feed-filters .chip")
      .forEach((chip) =>
        chip.classList.toggle("is-active", chip === button),
      );
    renderActivity();
  });

  const settingsSelector =
    "#language, #voice, #speed, #volume, #template, #gift-template, #max-len, #cooldown, #min-gift, #blacklist, #read-gifts, #transliterate, #chat-only-followers, #chat-only-subscribers, #like-alerts-enabled, #like-alert-mode, #like-milestones, #like-every-step, #like-alert-template";
  document.querySelectorAll(settingsSelector).forEach((element) => {
    element.addEventListener("input", () => {
      if (element.id === "speed") updateSpeedLabel();
      if (element.id === "volume") {
        updateVolumeLabel();
        player.setVolume(Number($<HTMLInputElement>("#volume").value));
      }
      if (element.id === "like-milestones" || element.id === "like-every-step") {
        updateLikeAlertControls();
      }
      markSettingsDirty();
    });
    element.addEventListener("change", () => {
      if (element.id === "language") {
        settingsDirty = true;
        settingsRevision += 1;
        renderVoice();
        if (saveTimer) window.clearTimeout(saveTimer);
        void saveSettings();
      } else if (element.id === "voice") {
        settingsDirty = true;
        settingsRevision += 1;
        if (saveTimer) window.clearTimeout(saveTimer);
        void saveSettings();
      } else if (
        element.id === "chat-only-followers" ||
        element.id === "chat-only-subscribers"
      ) {
        updateAudienceFilterHint();
        settingsDirty = true;
        settingsRevision += 1;
        if (saveTimer) window.clearTimeout(saveTimer);
        void saveSettings();
      } else if (
        element.id === "like-alerts-enabled" ||
        element.id === "like-alert-mode"
      ) {
        updateLikeAlertControls();
        settingsDirty = true;
        settingsRevision += 1;
        if (saveTimer) window.clearTimeout(saveTimer);
        void saveSettings();
      } else {
        if (element.id === "volume") {
          updateVolumeLabel();
          player.setVolume(Number($<HTMLInputElement>("#volume").value));
        }
        if (element.id === "like-milestones" || element.id === "like-every-step") {
          updateLikeAlertControls();
        }
        markSettingsDirty();
      }
    });
  });

  const appConfigSelector = "#queue-capacity, #server-port, #auto-connect, #lan-enabled";
  document.querySelectorAll(appConfigSelector).forEach((element) => {
    element.addEventListener("input", markAppConfigDirty);
    element.addEventListener("change", () => {
      if (element.id === "lan-enabled") {
        appConfigDirty = true;
        appConfigRevision += 1;
        if (appConfigTimer) window.clearTimeout(appConfigTimer);
        void saveAppConfig();
      } else {
        markAppConfigDirty();
      }
    });
  });

  document.addEventListener(
    "pointerdown",
    () => {
      void unlockAudio();
    },
    { passive: true },
  );
  $("#audio-banner").addEventListener("click", () => void unlockAudio());
}

async function toggleConnection(): Promise<void> {
  if (!state) return;
  const status = state.connection.status;
  if (
    status === "live" ||
    status === "waiting" ||
    status === "reconnecting" ||
    status === "offline" ||
    status === "error" ||
    status === "connecting"
  ) {
    await command("disconnect");
    return;
  }

  const input = $<HTMLInputElement>("#username");
  const username = input.value.trim().replace(/^@/, "");
  if (!username) {
    toast(t().connect.enterUsernameError, "error");
    input.focus();
    return;
  }
  const button = $<HTMLButtonElement>("#connect-btn");
  button.disabled = true;
  try {
    applyState(
      await transport.call<AppStateDto>("connect", { username }),
    );
  } catch (error) {
    toast(message(error), "error");
  } finally {
    button.disabled = false;
  }
}

async function speakTest(): Promise<void> {
  const input = $<HTMLInputElement>("#test-text");
  const text = input.value.trim();
  if (!text) {
    input.focus();
    return;
  }
  try {
    if (settingsDirty) {
      if (saveTimer) window.clearTimeout(saveTimer);
      await saveSettings();
    }
    applyState(await transport.call<AppStateDto>("speak", { text }));
    toast(t().toasts.queuedSpeech);
  } catch (error) {
    toast(message(error), "error");
  }
}

async function command(
  name: string,
  args: Record<string, unknown> = {},
): Promise<void> {
  try {
    const next = await transport.call<AppStateDto>(name, args);
    if (next) applyState(next);
  } catch (error) {
    toast(message(error), "error");
  }
}

function markSettingsDirty(): void {
  settingsDirty = true;
  settingsRevision += 1;
  $("#save-hint").textContent = t().saveState.saving;
  if (saveTimer) window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => void saveSettings(), 650);
}

async function saveSettings(): Promise<void> {
  if (!state) return;
  if (saving) return;
  saving = true;
  const revision = settingsRevision;
  try {
    const settings = collectSettings();
    const next = await transport.call<AppStateDto>("update_settings", {
      settings,
    });
    state = next;
    if (revision === settingsRevision) {
      settingsDirty = false;
      $("#save-hint").textContent = t().saveState.saved;
    } else {
      window.setTimeout(() => void saveSettings(), 200);
    }
    renderVoice();
    renderSettings(false);
    renderNow();
    renderQueue();
    renderStats();
  } catch (error) {
    toast(`Could not save settings: ${message(error)}`, "error");
    $("#save-hint").textContent = t().saveState.notSaved;
  } finally {
    saving = false;
  }
}

function markAppConfigDirty(): void {
  appConfigDirty = true;
  appConfigRevision += 1;
  $("#app-save-hint").textContent = t().saveState.saving;
  if (appConfigTimer) window.clearTimeout(appConfigTimer);
  appConfigTimer = window.setTimeout(() => void saveAppConfig(), 650);
}

async function saveAppConfig(): Promise<void> {
  if (!state) return;
  if (savingAppConfig) return;
  savingAppConfig = true;
  const revision = appConfigRevision;
  try {
    const config = collectAppConfig();
    const next = await transport.call<AppStateDto>("update_app_config", {
      config,
    });
    state = next;
    if (revision === appConfigRevision) {
      appConfigDirty = false;
      $("#app-save-hint").textContent = t().saveState.saved;
    } else {
      window.setTimeout(() => void saveAppConfig(), 200);
    }
    renderStatus();
    renderAppSettings(false);
    renderQueue();
  } catch (error) {
    toast(`Could not save app settings: ${message(error)}`, "error");
    $("#app-save-hint").textContent = t().saveState.notSaved;
  } finally {
    savingAppConfig = false;
  }
}

function collectAppConfig(): AppConfig {
  const current = state?.config;
  const queueCapacity = Number($<HTMLInputElement>("#queue-capacity").value);
  const serverPort = Number($<HTMLInputElement>("#server-port").value);
  const lanCheckbox = $<HTMLInputElement>("#lan-enabled");
  return {
    queueCapacity: clamp(
      Math.round(queueCapacity) || current?.queueCapacity || 15,
      1,
      500,
    ),
    autoConnect: $<HTMLInputElement>("#auto-connect").checked,
    serverPort: clamp(
      Math.round(serverPort) || current?.serverPort || 8787,
      1,
      65535,
    ),
    lanEnabled: lanCheckbox ? lanCheckbox.checked : (current?.lanEnabled ?? true),
  };
}

function collectSettings(): TtsSettings {
  const current = state?.settings;
  const language = $<HTMLSelectElement>("#language").value || "auto";
  const voice = $<HTMLSelectElement>("#voice").value;
  const speed = Number($<HTMLInputElement>("#speed").value);
  const rawVolume = Number($<HTMLInputElement>("#volume").value);
  const volume = Number.isFinite(rawVolume)
    ? clamp(rawVolume, 0, 1)
    : (current?.volume ?? 1);
  const parsedMilestones = parseLikeMilestones(
    $<HTMLInputElement>("#like-milestones").value,
  );
  const fallbackMilestones =
    current?.likeMilestones && current.likeMilestones.length > 0
      ? current.likeMilestones
      : [500, 1000, 2000, 5000, 10000];
  const rawStep = Number($<HTMLInputElement>("#like-every-step").value);
  const likeEveryStep = Math.max(
    10,
    Math.round(Number.isFinite(rawStep) && rawStep > 0 ? rawStep : (current?.likeEveryStep ?? 500)),
  );
  const likeAlertMode: LikeAlertMode =
    $<HTMLSelectElement>("#like-alert-mode").value === "every"
      ? "every"
      : "milestones";
  return {
    language,
    voice: voice || current?.voice || "Bella",
    speed: clamp(speed, 0.5, 2),
    volume,
    template: $<HTMLInputElement>("#template").value,
    giftTemplate: $<HTMLInputElement>("#gift-template").value,
    maxLen: clamp(Number($<HTMLInputElement>("#max-len").value) || 150, 10, 500),
    cooldownSecs: clamp(
      Number($<HTMLInputElement>("#cooldown").value) || 0,
      0,
      60,
    ),
    minGiftDiamonds: Math.max(
      0,
      Number($<HTMLInputElement>("#min-gift").value) || 0,
    ),
    blacklist: $<HTMLTextAreaElement>("#blacklist")
      .value.split(/[\n,]+/)
      .map((word) => word.trim())
      .filter(Boolean),
    readGifts: $<HTMLInputElement>("#read-gifts").checked,
    transliterate: $<HTMLInputElement>("#transliterate").checked,
    chatOnlyFollowers: $<HTMLInputElement>("#chat-only-followers").checked,
    chatOnlySubscribers: $<HTMLInputElement>("#chat-only-subscribers").checked,
    likeAlertsEnabled: $<HTMLInputElement>("#like-alerts-enabled").checked,
    likeAlertMode,
    likeMilestones:
      parsedMilestones.length > 0 ? parsedMilestones : fallbackMilestones,
    likeEveryStep,
    likeAlertTemplate: $<HTMLInputElement>("#like-alert-template").value,
  };
}

function parseLikeMilestones(raw: string): number[] {
  const nums = raw
    .split(/[\s,;]+/)
    .map((token) => token.trim())
    .filter(Boolean)
    .map((token) => Number(token))
    .filter((n) => Number.isFinite(n) && Number.isInteger(n) && n > 0);
  return Array.from(new Set(nums)).sort((a, b) => a - b);
}

function updateAudienceFilterHint(): void {
  const tr = t();
  const followers = $<HTMLInputElement>("#chat-only-followers").checked;
  const subscribers = $<HTMLInputElement>("#chat-only-subscribers").checked;
  const hint = $("#audience-filter-hint");
  if (!followers && !subscribers) {
    hint.textContent = tr.filters.audienceHintAll;
  } else if (followers && subscribers) {
    hint.textContent = tr.filters.audienceHintBoth;
  } else if (followers) {
    hint.textContent = tr.filters.audienceHintFollowers;
  } else {
    hint.textContent = tr.filters.audienceHintSubscribers;
  }
}

function updateLikeAlertControls(): void {
  const tr = t();
  const enabled = $<HTMLInputElement>("#like-alerts-enabled").checked;
  const mode = $<HTMLSelectElement>("#like-alert-mode").value;
  $("#like-alerts-config").classList.toggle("hidden", !enabled);
  $("#like-milestones-field").classList.toggle("hidden", mode === "every");
  $("#like-every-field").classList.toggle("hidden", mode !== "every");

  const milestonesInput = $<HTMLInputElement>("#like-milestones");
  const milestonesHint = $("#like-milestones-hint");
  const parsed = parseLikeMilestones(milestonesInput.value);
  const invalidMilestones =
    enabled && mode !== "every" && parsed.length === 0;
  milestonesInput.classList.toggle("input-invalid", invalidMilestones);
  milestonesHint.classList.toggle("hint-error", invalidMilestones);
  milestonesHint.textContent = invalidMilestones
    ? tr.filters.likeMilestonesInvalid
    : tr.filters.likeMilestonesHint;

  const stepInput = $<HTMLInputElement>("#like-every-step");
  const rawStep = Number(stepInput.value);
  const invalidStep =
    enabled && mode === "every" && (!Number.isFinite(rawStep) || rawStep < 10);
  stepInput.classList.toggle("input-invalid", invalidStep);
  const effectiveStep = Number.isFinite(rawStep) && rawStep >= 10
    ? Math.round(rawStep)
    : 10;
  const stepHint = $("#like-every-step-hint");
  stepHint.classList.toggle("hint-error", invalidStep);
  stepHint.textContent = tr.filters.likeEveryStepHint(effectiveStep);
}

function updateSpeedLabel(): void {
  const speed = Number($<HTMLInputElement>("#speed").value);
  $("#speed-value").textContent = `${speed.toFixed(2)}×`;
}

function updateVolumeLabel(): void {
  const volume = clamp(Number($<HTMLInputElement>("#volume").value), 0, 1);
  $("#volume-value").textContent = `${Math.round(volume * 100)}%`;
}

function matchesFilter(entry: ActivityEvent): boolean {
  if (feedFilter === "all") return true;
  if (feedFilter === "gift") return entry.kind === "gift";
  return entry.kind === "chat" || entry.kind === "test";
}

async function unlockAudio(): Promise<void> {
  await player.unlock();
  if (!player.suspended) hideAudioBanner();
}

function showAudioBanner(): void {
  $("#audio-banner").classList.remove("hidden");
}

function hideAudioBanner(): void {
  $("#audio-banner").classList.add("hidden");
}

function toast(messageText: string, kind: "info" | "error" = "info"): void {
  const element = $("#toast");
  element.textContent = messageText;
  element.className = `toast toast-${kind}`;
  if (toastTimer) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    element.classList.add("hidden");
  }, 4800);
}

function setValue(selector: string, value: string): void {
  const input = document.querySelector<HTMLInputElement>(selector);
  if (input && document.activeElement !== input) input.value = value;
}

function displayVoice(voice: string): string {
  const tr = t();
  if (voice === "uk-UA-PolinaNeural") return tr.voice.polina;
  if (voice === "uk-UA-OstapNeural") return tr.voice.ostap;
  if (voice.startsWith("uk-UA-")) {
    return voice
      .replace(/^uk-UA-(\w+)Neural$/, `$1 (${tr.voice.ukrainianPrefix})`)
      .replace(/^uk-UA-/, `${tr.voice.ukrainianPrefix} `);
  }
  return voice
    .replace(/^expr-voice-(\d)-([fm])$/i, `${tr.voice.voicePrefix} $1$2`)
    .replace(/^kitten-/, "");
}

function kindLabel(kind: string): string {
  const tr = t();
  switch (kind) {
    case "chat":
      return tr.kinds.chat;
    case "gift":
      return tr.kinds.gift;
    case "like":
      return tr.kinds.like;
    case "test":
      return tr.kinds.test;
    case "follow":
      return tr.kinds.follow;
    case "share":
      return tr.kinds.share;
    case "subscribe":
      return tr.kinds.subscribe;
    default:
      return kind.toUpperCase() || tr.kinds.event;
  }
}

function kindClass(kind: string): string {
  switch (kind) {
    case "gift":
      return "badge-amber";
    case "like":
      return "badge-rose";
    case "follow":
      return "badge-blue";
    case "share":
      return "badge-blue";
    case "subscribe":
      return "badge-violet";
    case "test":
      return "badge-muted";
    default:
      return "badge-mint";
  }
}

function timeAgo(at: number): string {
  const tr = t();
  const seconds = Math.max(0, Math.round((Date.now() - at) / 1000));
  if (seconds < 5) return tr.time.now;
  if (seconds < 60) return tr.time.s(seconds);
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return tr.time.m(minutes);
  return tr.time.h(Math.floor(minutes / 60));
}

function formatNumber(value: number): string {
  return new Intl.NumberFormat(uiLang === "uk" ? "uk-UA" : "en-US", {
    notation: "compact",
  }).format(value);
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function message(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

function esc(value: string): string {
  return value.replace(/[&<>"']/g, (character) => {
    switch (character) {
      case "&":
        return "&amp;";
      case "<":
        return "&lt;";
      case ">":
        return "&gt;";
      case '"':
        return "&quot;";
      default:
        return "&#39;";
    }
  });
}

function shell(): string {
  return `
<div class="app-shell">
  <header class="topbar">
    <div class="brand">
      <div class="brand-mark" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></div>
      <div>
        <div class="brand-name">Yapper</div>
        <div id="brand-sub" class="brand-sub">TikTok LIVE → local voice</div>
      </div>
    </div>
    <div class="topbar-right">
      <span id="server-badge" class="badge badge-muted badge-clickable hidden">LAN server</span>
      <div class="lang-switch" role="group" aria-label="Interface language">
        <button id="ui-lang-en" type="button" class="lang-switch-btn">EN</button>
        <button id="ui-lang-uk" type="button" class="lang-switch-btn">UA</button>
      </div>
      <span id="status-pill" class="status-pill status-idle"><i></i><span>Not connected</span></span>
    </div>
  </header>

  <main class="layout">
    <aside class="col-left">
      <section class="card">
        <div class="card-head">
          <h2 id="connect-title">Connect</h2>
          <span id="connect-anon-hint" class="hint">anonymous · no login</span>
        </div>
        <form id="connect-form" class="connect-form">
          <div class="input-affix">
            <span>@</span>
            <input id="username" placeholder="tiktok_username" autocomplete="off" spellcheck="false" maxlength="32" aria-label="TikTok username">
          </div>
          <button id="connect-btn" class="btn btn-primary" type="submit">Connect</button>
        </form>
        <div id="connect-meta" class="connect-meta">
          <p class="hint">No login needed. Enter the streamer’s handle to start reading chat.</p>
        </div>
      </section>

      <section class="card">
        <div class="card-head">
          <h2 id="voice-title">Voice</h2>
          <span id="engine-badge" class="badge badge-muted">engine</span>
        </div>
        <p id="engine-line" class="hint engine-line"></p>
        <div class="voice-grid">
          <label class="field field-wide">
            <span id="spoken-language-label" class="field-label">Spoken language</span>
            <select id="language" class="select">
              <option value="auto">Auto (UK + EN)</option>
              <option value="uk">Ukrainian</option>
              <option value="en">English</option>
            </select>
          </label>
          <label class="field">
            <span id="voice-select-label" class="field-label">Voice</span>
            <select id="voice" class="select"></select>
          </label>
          <label class="field">
            <span class="field-label"><span id="speed-label-text">Speed</span> <b id="speed-value">1.00×</b></span>
            <input id="speed" class="range" type="range" min="0.5" max="2" step="0.05" value="1">
          </label>
          <label class="field field-wide">
            <span class="field-label"><span id="volume-label-text">Volume</span> <b id="volume-value">100%</b></span>
            <input id="volume" class="range" type="range" min="0" max="1" step="0.01" value="1">
          </label>
        </div>
        <p id="language-note" class="note hidden"></p>
        <p id="engine-note" class="note hidden"></p>
        <div id="models-section" class="models-section">
          <div class="models-header">
            <div class="models-header-left">
              <span id="models-title-text" class="models-title">Local speech models</span>
              <span id="models-summary-badge" class="badge badge-muted">models</span>
            </div>
            <button id="models-toggle-btn" class="btn btn-ghost btn-sm" type="button">
              <span id="models-toggle-text">Manage</span>
              <span class="chevron">▾</span>
            </button>
          </div>
          <div id="models-warning-banner" class="models-warning-banner hidden">
            <span class="warning-icon">⚠</span>
            <div class="warning-text">
              <strong id="mock-warning-title">Mock voice active</strong>
              <p id="mock-warning-body">Download a KittenTTS model below to enable real neural voice synthesis on this device.</p>
            </div>
          </div>
          <div id="models-list" class="models-list"></div>
        </div>
        <form id="test-form" class="test-form">
          <input id="test-text" class="input" placeholder="Test the voice…" maxlength="150">
          <button id="speak-btn" class="btn" type="submit">Speak</button>
        </form>
      </section>

      <details class="card filters" id="filters">
        <summary class="card-head filters-summary">
          <h2 id="filters-title">Filters &amp; gifts</h2>
          <span id="save-hint" class="hint">Saved</span>
        </summary>
        <div class="filters-body">
          <label class="field">
            <span id="chat-template-label" class="field-label">Chat template</span>
            <input id="template" class="input" maxlength="300">
          </label>
          <p class="hint"><span id="chat-placeholders-label">Placeholders:</span> <code>{user}</code> <code>{text}</code></p>
          <label class="field">
            <span id="gift-template-label" class="field-label">Gift template</span>
            <input id="gift-template" class="input" maxlength="300">
          </label>
          <p class="hint"><span id="gift-placeholders-label">Placeholders:</span> <code>{user}</code> <code>{gift}</code> <code>{count}</code></p>
          <div class="grid-2">
            <label class="field">
              <span id="max-chars-label" class="field-label">Max characters</span>
              <input id="max-len" type="number" min="10" max="500" class="input">
            </label>
            <label class="field">
              <span id="cooldown-label" class="field-label">Cooldown (s)</span>
              <input id="cooldown" type="number" min="0" max="60" class="input">
            </label>
          </div>
          <label class="check"><input id="read-gifts" type="checkbox"> <span id="read-gifts-label">Read gifts aloud</span></label>
          <label class="check"><input id="transliterate" type="checkbox"> <span id="transliterate-label">Transliterate other scripts</span></label>
          <label class="field">
            <span id="min-gift-label" class="field-label">Minimum gift diamonds</span>
            <input id="min-gift" type="number" min="0" class="input">
          </label>
          <label class="field">
            <span id="blacklist-label" class="field-label">Blacklist words</span>
            <textarea id="blacklist" class="input textarea" rows="2" placeholder="one per line"></textarea>
          </label>
          <div class="filter-group" id="audience-filter-group">
            <div id="audience-filter-title" class="filter-group-title">Audience filter</div>
            <label class="check"><input id="chat-only-followers" type="checkbox"> <span id="chat-only-followers-label">Followers only</span></label>
            <label class="check"><input id="chat-only-subscribers" type="checkbox"> <span id="chat-only-subscribers-label">Paid subscribers only</span></label>
            <p id="audience-filter-hint" class="hint">When both are unchecked, everyone's chat is read. Check one or both to allow only selected groups.</p>
          </div>
          <div class="filter-group" id="like-alerts-group">
            <div id="like-alerts-title" class="filter-group-title">Like milestone alerts</div>
            <label class="check"><input id="like-alerts-enabled" type="checkbox"> <span id="like-alerts-enabled-label">Announce stream like milestones</span></label>
            <div id="like-alerts-config" class="like-alerts-config hidden">
              <label class="field">
                <span id="like-alert-mode-label" class="field-label">Trigger mode</span>
                <select id="like-alert-mode" class="select">
                  <option value="milestones">Specific milestones (500, 1000, 2000…)</option>
                  <option value="every">Every X likes (500, 1000, 1500…)</option>
                </select>
              </label>
              <label class="field" id="like-milestones-field">
                <span id="like-milestones-label" class="field-label">Milestones (comma-separated)</span>
                <input id="like-milestones" class="input" type="text" placeholder="500, 1000, 2000, 5000, 10000" autocomplete="off" spellcheck="false">
                <span id="like-milestones-hint" class="hint">Positive numbers separated by commas.</span>
              </label>
              <label class="field hidden" id="like-every-field">
                <span id="like-every-step-label" class="field-label">Every X likes</span>
                <input id="like-every-step" class="input" type="number" min="10" step="50" value="500">
                <span id="like-every-step-hint" class="hint">Fires at 500, 1000, 1500… (min 10)</span>
              </label>
              <label class="field">
                <span id="like-template-label" class="field-label">Like alert template</span>
                <input id="like-alert-template" class="input" maxlength="300" placeholder="{likes} likes on stream!">
              </label>
              <p class="hint"><span id="like-placeholders-label">Placeholders:</span> <code>{likes}</code></p>
            </div>
          </div>
        </div>
      </details>

      <details class="card filters app-settings" id="app-settings">
        <summary class="card-head filters-summary">
          <h2 id="app-settings-title">App settings</h2>
          <span id="app-save-hint" class="hint">Saved</span>
        </summary>
        <div class="filters-body">
          <label class="field">
            <span id="ui-language-label" class="field-label">Interface language</span>
            <select id="ui-language" class="select">
              <option value="en">English (EN)</option>
              <option value="uk">Українська (UA)</option>
            </select>
          </label>
          <div class="grid-2">
            <label class="field">
              <span id="queue-capacity-label" class="field-label">Queue capacity</span>
              <input id="queue-capacity" type="number" min="1" max="500" class="input">
            </label>
            <label class="field" id="server-port-field">
              <span id="server-port-label" class="field-label">Server port</span>
              <input id="server-port" type="number" min="1" max="65535" class="input">
            </label>
          </div>
          <label class="check"><input id="auto-connect" type="checkbox"> <span id="auto-connect-label">Connect automatically on launch</span></label>
          <label class="check"><input id="lan-enabled" type="checkbox" checked> <span id="lan-enabled-label">Enable LAN Web Server</span></label>
          <button id="lan-url-box" type="button" class="lan-url-box">
            <span class="lan-url-head">
              <span id="lan-url-label" class="field-label">LAN Web UI / OBS URL</span>
              <span id="lan-copy-badge" class="lan-copy-badge">Click to copy</span>
            </span>
            <span id="lan-url-text" class="lan-url-link">http://127.0.0.1:8787</span>
          </button>
          <p class="hint" id="app-settings-note">Auto-connect uses the last saved username. Queue capacity applies immediately.</p>
        </div>
      </details>
    </aside>

    <section class="col-right">
      <section class="card now">
        <div class="card-head">
          <div class="now-heading">
            <span class="eq is-idle" id="eq" aria-hidden="true"><i></i><i></i><i></i><i></i></span>
            <h2 id="now-title">Now speaking</h2>
          </div>
          <div class="row-actions">
            <button id="pause-btn" class="btn btn-ghost" type="button">Pause</button>
            <button id="skip-btn" class="btn btn-ghost" type="button">Skip</button>
          </div>
        </div>
        <div id="now-body"></div>
      </section>

      <div class="columns">
        <section class="card queue">
          <div class="card-head">
            <h2><span id="queue-title-text">Queue</span> <span id="queue-count" class="count">0/15</span></h2>
            <button id="clear-btn" class="btn btn-ghost" type="button">Clear</button>
          </div>
          <div id="queue-list" class="list scroll"></div>
        </section>

        <section class="card activity">
          <div class="card-head">
            <h2 id="activity-title">Live activity</h2>
            <div class="chips" id="feed-filters">
              <button id="filter-all-btn" data-filter="all" class="chip is-active" type="button">All</button>
              <button id="filter-chat-btn" data-filter="chat" class="chip" type="button">Chat</button>
              <button id="filter-gift-btn" data-filter="gift" class="chip" type="button">Gifts</button>
            </div>
          </div>
          <div id="activity-list" class="list scroll"></div>
        </section>
      </div>
    </section>
  </main>

  <footer class="statusbar">
    <span><b id="stat-received">0</b> <span id="stat-received-label">received</span></span>
    <span><b id="stat-spoken">0</b> <span id="stat-spoken-label">spoken</span></span>
    <span><b id="stat-filtered">0</b> <span id="stat-filtered-label">filtered</span></span>
    <span><b id="stat-dropped">0</b> <span id="stat-dropped-label">dropped</span></span>
    <span id="data-dir" class="statusbar-dir"></span>
  </footer>
</div>
<button id="audio-banner" class="audio-banner hidden" type="button">Click anywhere to enable audio</button>
<div id="toast" class="toast hidden"></div>`;
}

"use strict";

(() => {
  const TAURI = window.__TAURI__;
  const invoke = TAURI && TAURI.core && typeof TAURI.core.invoke === "function"
    ? TAURI.core.invoke.bind(TAURI.core)
    : null;
  const listen = TAURI && TAURI.event && typeof TAURI.event.listen === "function"
    ? TAURI.event.listen.bind(TAURI.event)
    : null;
  const I18N = window.MediaGlassI18n || null;
  const LANGUAGE_SETTINGS = ["auto", "es", "en"];

  function t(key, vars) {
    return I18N ? I18N.t(key, vars) : key;
  }

  function activeLocale() {
    return I18N ? I18N.getLocale() : "es";
  }

  function normalizeLanguageSetting(value) {
    const raw = String(value || "auto")
      .trim()
      .toLowerCase();
    return LANGUAGE_SETTINGS.includes(raw) ? raw : "auto";
  }

  function normalizeUpdateChannel(value) {
    return String(value || "")
      .trim()
      .toLowerCase() === "beta"
      ? "beta"
      : "stable";
  }

  const MAX_RETRIES = 3;
  const MAX_LOGS = 250;
  const DETECT_DELAY_MS = 150;
  const GITHUB_REPO_URL = "https://github.com/Kernel-Panic92/mediaglassdownloader";
  const GITHUB_RELEASES_URL = GITHUB_REPO_URL + "/releases";
  const GITHUB_ISSUES_URL = GITHUB_REPO_URL + "/issues";
  const GPL_LICENSE_URL = "https://www.gnu.org/licenses/gpl-3.0.html";
  const DOWNLOADS_FILTER_KEY = "mediaglass.downloads.filter";
  const DOWNLOADS_TYPE_FILTER_KEY = "mediaglass.downloads.typeFilter";
  const DOWNLOADS_SORT_KEY = "mediaglass.downloads.sort";
  const DOWNLOADS_SORT_DIRECTION_KEY = "mediaglass.downloads.sortDirection";
  const DOWNLOADS_SORT_OPTIONS = [
    "manual",
    "name",
    "platform",
    "media_type",
    "size",
    "status",
    "created_at",
  ];
  const TASK_PRIORITIES = ["high", "normal", "low"];
  const THEME_STORAGE_KEY = "mediaglass.theme";
  const AUTO_UPDATE_CHECK_DELAY_MS = 5000;
  const AUTO_UPDATE_CHECK_BETA_INTERVAL_MS = 30 * 60 * 1000;
  const AUTO_UPDATE_CHECK_STABLE_INTERVAL_MS = 4 * 60 * 60 * 1000;
  const LAST_UPDATE_CHECK_KEY = "mediaglass.lastUpdateCheck";
  const LAST_UPDATE_CHECK_VERSION_KEY = "mediaglass.lastUpdateCheckVersion";
  const DISMISSED_UPDATE_KEY = "dismissed_update_version";
  const HOSTER_CLASS_MAP = {
    mediafire: "mediafire",
    pixeldrain: "pixeldrain",
    gofile: "gofile",
    "google drive": "gdrive",
    googledrive: "gdrive",
    gdrive: "gdrive",
    dropbox: "dropbox",
  };
  const YTDLP_PLATFORMS = [
    "YouTube",
    "YouTube Music",
    "TikTok",
    "Instagram",
    "Reddit",
    "Twitch",
    "Facebook",
    "Vimeo",
    "SoundCloud",
    "Bandcamp",
    "Bilibili",
    "Kick",
    "Pinterest",
    "yt-dlp",
  ];
  const AUTO_AUDIO_PLATFORMS = ["YouTube Music", "SoundCloud", "Bandcamp"];
  const AUDIO_FORMATS = ["mp3", "m4a", "opus", "flac"];
  const AUDIO_QUALITIES = ["best", "320", "192", "128"];
  const AUDIO_MEDIA_EXTENSIONS = new Set([
    "mp3",
    "m4a",
    "aac",
    "opus",
    "ogg",
    "flac",
    "wav",
  ]);
  const VIDEO_MEDIA_EXTENSIONS = new Set(["mp4", "webm", "mkv", "mov"]);
  const IMAGE_MEDIA_EXTENSIONS = new Set(["png", "jpg", "jpeg", "webp", "gif"]);
  const SPEED_HISTORY_LIMIT = 120;
  const SPEED_CHART_WIDTH = 640;
  const SPEED_CHART_BASELINE = 128;
  const SPEED_CHART_TOP = 14;
  const DOWNLOADS_PAGE_SIZE = 80;
  const LIBRARY_PAGE_SIZE = 60;
  const LIBRARY_TABS = ["all", "audio", "playlists", "video", "images"];
  const DOWNLOADS_TYPE_FILTERS = ["all", "audio", "video", "image", "other"];
  const GRABBER_PAGE_SIZE = 50;
  // Máximo de filas DOM por página del Capturador (tarjetas de paquete + tareas).
  const GRABBER_MAX_ROWS_PER_PAGE = 80;

  const STATUS = {
    queued: { labelKey: "common.statusQueued" },
    downloading: { labelKey: "common.statusDownloading" },
    paused: { labelKey: "common.statusPaused" },
    completed: { labelKey: "common.statusCompleted" },
    failed: { labelKey: "common.statusFailed" },
  };
  const CONTROLS = ["running", "paused", "stopped"];
  const LOG_LEVELS = { info: "INFO", warn: "AVISO", error: "ERROR" };
  const TOAST_TONES = ["info", "success", "error"];

  const state = {
    initialized: false,
    themePreference: "system",
    pendingEvents: [],
    tasks: [],
    linkPackages: [],
    grabberExpanded: new Set(),
    grabberSelectedIds: new Set(),
    grabberSelectionAnchor: null,
    grabberBatchBusy: false,
    groups: [],
    groupIndex: new Map(),
    taskIndex: new Map(),
    taskElements: new Map(),
    groupElements: new Map(),
    groupCollapsed: new Map(),
    removingGroups: new Set(),
    selectedTaskIds: new Set(),
    searchQuery: "",
    downloadsSearchQuery: "",
    resolveJobs: new Map(),
    deleteTarget: null,
    deleteBusy: false,
    batchBusy: false,
    taskSpeeds: new Map(),
    metrics: { speedBps: 0, etaSeconds: null, lastSpeedBps: 0, lastEtaSeconds: null },
    speedHistory: [],
    detectedPlatform: null,
    taskSignatures: new Map(),
    taskStatusKeys: new Map(),
    groupSignatures: new Map(),
    groupTaskOrder: new Map(),
    renderedGroupOrder: [],
    visualFrame: null,
    queueSyncPending: false,
    pendingProgressTasks: new Set(),
    pendingProgressGroups: new Set(),
    pendingLogEntries: [],
    downloadsPage: 0,
    downloadsPageCount: 1,
    linkGrabberPage: 0,
    linkGrabberPageCount: 1,
    grabberDirty: false,
    windowHiddenByTray: false,
    uiSuspended: false,
    dashboardDirty: false,
    filter: "all",
    downloadsSortKey: "manual",
    downloadsSortDirection: "asc",
    downloadsTypeFilter: "all",
    dragState: null,
    dragCancel: null,
    libraryTab: "all",
    librarySearchQuery: "",
    libraryPage: 0,
    libraryPageCount: 1,
    libraryAudioIds: [],
    libraryRenderedKey: "",
    libraryItems: [],
    libraryLoaded: false,
    libraryScanning: false,
    libraryDirty: true,
    libraryScanRequestId: 0,
    libraryRevision: 0,
    thumbnailDataCache: new Map(),
    thumbnailPending: new Map(),
    extractionStatus: new Map(),
    extractPasswordTaskId: null,
    archivePasswordsBusy: false,
    extractionActionBusy: new Set(),
    runtimeLimitsBusy: false,
    runtimeLimitsPending: false,
    groupActionBusy: new Set(),
    speedLimitUnit: "KB",
    lastEnabledSpeedKbps: 1024,
    omnibarTarget: "grabber",
    activeView: "dashboard",
    recentLogs: [],
    config: {
      downloadDir: "",
      hasPixivToken: false,
      hasXSession: false,
      maxConcurrentDownloads: 2,
      maxConnectionsPerDownload: 4,
      speedLimitKbps: 0,
      autoExtract: false,
      deleteAfterExtract: false,
      createExtractSubfolder: true,
      maxExtractSizeGb: 16,
      archivePasswordsCount: 0,
      organizeByPlatform: true,
      minimizeToTray: true,
      clipboardMonitor: false,
      clipboardAutoEnqueue: true,
      notificationsEnabled: true,
      defaultYoutubeQuality: "best",
      audioFormat: "mp3",
      audioQuality: "best",
      embedMetadata: true,
      embedThumbnail: true,
      youtubeCookiesBrowser: "",
      startWithWindows: false,
      autoCheckUpdates: true,
      updateChannel: "stable",
      language: "auto",
    },
    savedDownloadDir: "",
    control: "running",
    adding: false,
    savingConfig: false,
    pickingFolder: false,
    queueBusy: false,
    updatingYtDlp: false,
    ytDlpVersion: null,
    ytDlpVersionLoaded: false,
    ffmpegVersion: null,
    ffmpegVersionLoaded: false,
    qualityUserOverride: false,
    lastDetectedPlatform: null,
    searchOpen: false,
    searchSource: "youtube",
    searchQuery: "",
    searchSeq: 0,
    searchLoading: false,
    searchError: "",
    searchResults: [],
    dismissedUpdateVersion: "",
    autoUpdateTimer: null,
    autoUpdateInterval: null,
    autoUpdateInFlight: false,
    autoUpdateSeq: 0,
    pixivBrowserOpening: false,
    pixivLoggingIn: false,
    pixivLoginSaving: false,
    pixivLoginError: null,
    xLoggingIn: false,
    xForgetting: false,
    xLoginError: null,
    xManualSaving: false,
    xImportingCookies: false,
    accountsXCookiesMessage: "",
    accountsXCookiesKey: null,
    accountsXCookiesParams: null,
    accountsXCookiesError: false,
    accountModalProvider: null,
    accountModalReturnFocus: null,
    updatingCheck: false,
    updateChannelBusy: false,
    updateInfo: null,
    updateError: null,
    liveUpdate: null,
    liveUpdateInstalling: false,
    liveUpdateStage: "",
    liveUpdateDownloaded: 0,
    liveUpdateTotal: null,
    liveUpdatePercent: 0,
    liveUpdateError: "",
    updateModalOpen: false,
    updateModalReturnFocus: null,
    detectSeq: 0,
    detectTimer: null,
  };

  const els = {};

  const hasOwn = (object, key) => Object.prototype.hasOwnProperty.call(object, key);

  function cacheElements() {
    const ids = [
      "fatal-banner",
      "fatal-message",
      "new-download-btn",
      "nav-downloads-count",
      "nav-grabber-count",
      "nav-log-count",
      "nav-config-dot",
      "view-title",
      "view-subtitle",
      "main-body",
      "pause-btn",
      "pause-icon",
      "resume-icon",
      "pause-label",
      "retry-btn",
      "clear-btn",
      "kpi-progress-value",
      "kpi-progress-count",
      "kpi-progress-bar",
      "kpi-progress-fill",
      "kpi-speed-value",
      "kpi-eta-value",
      "kpi-speed-detail",
      "kpi-total-value",
      "kpi-total-detail",
      "kpi-platforms-value",
      "kpi-failed-value",
      "speed-history-svg",
      "speed-history-area",
      "speed-history-line",
      "speed-history-current",
      "speed-history-peak",
      "speed-history-average",
      "dash-progress-count",
      "dash-progress-value",
      "dash-progress-bar",
      "dash-progress-fill",
      "dash-stat-completed",
      "dash-stat-active",
      "dash-stat-paused",
      "dash-stat-failed",
      "dash-open-log",
      "dashboard-recent",
      "queue-summary",
      "select-all-checkbox",
      "queue-search-input",
      "queue-search-clear",
      "downloads-type-filter",
      "downloads-sort-select",
      "library-search-input",
      "library-search-clear",
      "library-refresh-btn",
      "library-refresh-label",
      "library-audio-header",
      "library-audio-title",
      "library-play-all-btn",
      "library-shuffle-all-btn",
      "library-content",
      "library-empty",
      "library-empty-title",
      "library-empty-text",
      "library-pagination",
      "library-prev-page",
      "library-next-page",
      "library-page-info",
      "downloads-sort-direction",
      "downloads-sort-direction-label",
      "status-max-concurrent",
      "status-max-connections",
      "status-speed-toggle",
      "status-speed-value",
      "status-speed-unit",
      "stop-btn",
      "batch-bar",
      "batch-count",
      "batch-pause-btn",
      "batch-resume-btn",
      "batch-cancel-btn",
      "batch-delete-btn",
      "batch-clear-btn",
      "delete-modal",
      "delete-modal-close",
      "delete-modal-summary",
      "delete-from-disk-checkbox",
      "delete-cancel-btn",
      "delete-confirm-btn",
      "grabber-list",
      "grabber-pagination",
      "grabber-prev-page",
      "grabber-next-page",
      "grabber-page-info",
      "grabber-empty",
      "grabber-start-all-btn",
      "grabber-select-all-checkbox",
      "grabber-batch-bar",
      "grabber-batch-count",
      "grabber-start-selected-btn",
      "grabber-remove-selected-btn",
      "grabber-clear-selection-btn",
      "grabber-clear-btn",
      "empty-state",
      "empty-title",
      "empty-text",
      "group-list",
      "downloads-pagination",
      "downloads-prev-page",
      "downloads-next-page",
      "downloads-page-info",
      "log-count",
      "clear-log-btn",
      "log-empty",
      "log-list",
      "config-form",
      "token-input",
      "token-help",
      "save-token-btn",
      "pixiv-login-status",
      "pixiv-login-status-text",
      "accounts-pixiv-status",
      "accounts-pixiv-browser-btn",
      "accounts-pixiv-login-btn",
      "accounts-pixiv-login-label",
      "accounts-pixiv-config-btn",
      "accounts-pixiv-disconnect-btn",
      "accounts-x-status",
      "accounts-x-login-btn",
      "accounts-x-login-label",
      "accounts-x-forget-btn",
      "accounts-x-config-btn",
      "accounts-x-disconnect-btn",
      "accounts-x-login-status",
      "accounts-x-login-status-text",
      "accounts-x-auth-token",
      "accounts-x-ct0",
      "accounts-x-save-cookies-btn",
      "accounts-x-import-cookies-btn",
      "accounts-x-cookies-file",
      "accounts-x-cookies-status",
      "accounts-youtube-config-btn",
      "accounts-youtube-cookies-status",
      "accounts-ytdlp-status",
      "accounts-youtube-browser",
      "accounts-ytdlp-version",
      "accounts-ytdlp-update-btn",
      "account-config-modal",
      "account-config-dialog",
      "account-config-title",
      "account-config-close",
      "pref-theme",
      "pref-language",
      "pref-max-concurrent",
      "pref-max-connections",
      "pref-speed-limit",
      "pref-youtube-quality",
      "pref-audio-format",
      "pref-audio-quality",
      "pref-embed-metadata",
      "pref-embed-thumbnail",
      "config-ffmpeg-status",
      "pref-auto-extract",
      "pref-create-extract-subfolder",
      "pref-delete-after-extract",
      "pref-max-extract-size",
      "pref-archive-password-input",
      "add-archive-password-btn",
      "clear-archive-passwords-btn",
      "archive-passwords-count",
      "extract-password-modal",
      "extract-password-close",
      "extract-password-file",
      "extract-password-input",
      "extract-password-cancel",
      "extract-password-confirm",
      "pref-organize",
      "pref-minimize-tray",
      "pref-notifications",
      "pref-clipboard",
      "pref-start-windows",
      "pref-clipboard-mode",
      "config-ytdlp-version",
      "update-ytdlp-btn",
      "folder-input",
      "browse-btn",
      "browse-label",
      "open-downloads-folder-btn",
      "clear-thumbnail-cache-btn",
      "save-config-btn",
      "save-config-label",
      "forget-token-btn",
      "config-dirty",
      "new-download-modal",
      "omnibar-form",
      "omnibar-input",
      "omnibar-target-grabber",
      "omnibar-target-downloads",
      "omnibar-submit",
      "search-panel",
      "search-source-youtube",
      "search-source-soundcloud",
      "search-panel-close",
      "search-status",
      "search-results",
      "modal-close-btn",
      "modal-config-btn",
      "modal-destination",
      "url-form",
      "url-input",
      "import-urls-btn",
      "send-to-grabber-btn",
      "urls-file-input",
      "url-lines-hint",
      "platform-badge",
      "youtube-quality-row",
      "youtube-quality",
      "audio-options-row",
      "youtube-audio-format",
      "youtube-audio-quality",
      "youtube-embed-metadata",
      "youtube-embed-thumbnail",
      "add-btn",
      "add-label",
      "toast-stack",
      "group-template",
      "task-template",
      "thumb-fallback-template",
      "log-template",
      "theme-label",
      "theme-toggle",
      "status-engine",
      "status-engine-label",
      "status-speed",
      "status-eta",
      "status-progress",
      "status-progress-fill",
      "about-engine-dot",
      "about-engine-label",
      "about-check-updates-btn",
      "about-whats-new-btn",
      "about-channel-stable",
      "about-channel-beta",
      "about-channel-badge",
      "about-channel-note",
      "resolve-pill",
      "resolve-pill-text",
      "resolve-banner-grabber",
      "resolve-banner-grabber-text",
      "resolve-banner-grabber-cancel",
      "resolve-banner-downloads",
      "resolve-banner-downloads-text",
      "resolve-banner-downloads-cancel",
      "about-quit-btn",
      "about-update-panel",
      "about-update-text",
      "about-open-release-btn",
      "about-open-repo-btn",
      "about-open-issues-btn",
      "about-open-releases-btn",
      "about-copy-diagnostics-btn",
      "about-kofi-btn",
      "about-diagnostics-status",
      "about-show-license-btn",
      "about-open-gpl-link",
      "about-license-text",
      "pref-auto-updates",
      "nav-about-badge",
      "update-banner",
      "update-banner-text",
      "update-banner-open",
      "update-banner-install",
      "update-banner-dismiss",
      "about-install-update-btn",
      "update-pill-btn",
      "update-pill-text",
      "update-modal",
      "update-modal-dialog",
      "update-modal-close",
      "update-modal-title",
      "update-modal-subtitle",
      "update-current-version",
      "update-new-version",
      "update-size-chip",
      "update-notes-container",
      "update-modal-progress",
      "update-modal-error",
      "update-modal-github",
      "update-modal-later",
      "update-modal-install",
    ];
    for (const id of ids) {
      els[camel(id)] = document.getElementById(id);
    }
    els.navItems = Array.from(document.querySelectorAll(".nav-item"));
    els.viewPanels = Array.from(document.querySelectorAll("[data-view-panel]"));
    els.filterPills = Array.from(document.querySelectorAll(".filter-pill"));
    els.filterCounts = new Map();
    for (const counter of document.querySelectorAll("[data-filter-count]")) {
      els.filterCounts.set(counter.dataset.filterCount, counter);
    }
  }

  function camel(id) {
    return id.replace(/-([a-z])/g, (_, letter) => letter.toUpperCase());
  }

  /* ---------------------------------------------------------------------
     Arranque
     --------------------------------------------------------------------- */

  function initPlayer() {
    const player = window.MediaGlassPlayer;
    if (!player || typeof player.init !== "function") {
      return;
    }
    player.init({
      onError: (message) => {
        showToast(message || t("player.playbackError"), "error");
      },
      openExternal: (taskId) => {
        if (typeof taskId === "string" && taskId.startsWith("library:")) {
          void handleOpenLibraryFile(taskId.slice("library:".length));
        } else {
          void handleOpenTaskFile(taskId);
        }
      },
    });
  }

  async function init() {
    cacheElements();
    bindStaticEvents();
    initPlayer();
    state.dismissedUpdateVersion = readDismissedUpdateVersion();
    state.filter = readStoredFilter() || "all";
    state.downloadsSortKey = readStoredDownloadsSortKey();
    state.downloadsSortDirection = readStoredDownloadsSortDirection();
    state.downloadsTypeFilter = readStoredDownloadsTypeFilter();
    syncFilterPills();
    syncDownloadsSortControls();
    syncRuntimeLimitControls();
    if (I18N) {
      I18N.onChange(() => {
        document.documentElement.lang = activeLocale();
        refreshDynamicTranslations();
      });
      try {
        await I18N.initI18n("auto");
      } catch (_error) {
        // Sin diccionarios disponibles la interfaz conserva los textos base.
      }
    }
    document.documentElement.lang = activeLocale();
    updateThemeLabel();
    updateUiSuspension();
    updateConfigUi();
    showView("dashboard");
    updateAllUi();

    if (!invoke || !listen) {
      showFatal(t("nav.fatalApiUnavailable"));
      disableInterface();
      return;
    }

    try {
      await attachBackendListeners();
      const initial = await invoke("get_initial_state");
      applyInitialState(initial);
      await applyLanguageSetting(state.config.language, false);
    } catch (error) {
      showFatal(t("nav.fatalInitialState", { error: normalizeError(error) }));
      disableInterface();
      return;
    }

    state.initialized = true;
    flushPendingEvents();
    updateAllUi();
    refreshYtDlpVersion();
    refreshFfmpegStatus();
    scheduleAutoUpdateCheck();
  }

  async function attachBackendListeners() {
    await listen("queue-updated", (event) => {
      routeBackendEvent({ type: "queue-updated", payload: event ? event.payload : null });
    });
    await listen("task-progress", (event) => {
      routeBackendEvent({ type: "task-progress", payload: event ? event.payload : null });
    });
    await listen("task-delta", (event) => {
      routeBackendEvent({ type: "task-delta", payload: event ? event.payload : null });
    });
    await listen("metrics-updated", (event) => {
      routeBackendEvent({ type: "metrics-updated", payload: event ? event.payload : null });
    });
    await listen("update-progress", (event) => {
      routeBackendEvent({ type: "update-progress", payload: event ? event.payload : null });
    });
    await listen("app-update-progress", (event) => {
      routeBackendEvent({ type: "app-update-progress", payload: event ? event.payload : null });
    });
    await listen("clipboard-url-detected", (event) => {
      routeBackendEvent({ type: "clipboard-url-detected", payload: event ? event.payload : null });
    });
    await listen("clipboard-auto-enqueue-result", (event) => {
      routeBackendEvent({
        type: "clipboard-auto-enqueue-result",
        payload: event ? event.payload : null,
      });
    });
    await listen("linkgrabber-updated", (event) => {
      routeBackendEvent({ type: "linkgrabber-updated", payload: event ? event.payload : null });
    });
    await listen("linkgrabber-capture-result", (event) => {
      routeBackendEvent({
        type: "linkgrabber-capture-result",
        payload: event ? event.payload : null,
      });
    });
    await listen("resolve-progress", (event) => {
      routeBackendEvent({ type: "resolve-progress", payload: event ? event.payload : null });
    });
    await listen("config-updated", (event) => {
      routeBackendEvent({ type: "config-updated", payload: event ? event.payload : null });
    });
    await listen("extraction-progress", (event) => {
      routeBackendEvent({ type: "extraction-progress", payload: event ? event.payload : null });
    });
    await listen("queue-control-updated", (event) => {
      routeBackendEvent({ type: "queue-control-updated", payload: event ? event.payload : null });
    });
    await listen("log", (event) => {
      routeBackendEvent({ type: "log", payload: event ? event.payload : null });
    });
    await listen("window-visibility-changed", (event) => {
      routeBackendEvent({
        type: "window-visibility-changed",
        payload: event ? event.payload : null,
      });
    });
  }

  function routeBackendEvent(event) {
    if (!state.initialized) {
      state.pendingEvents.push(event);
      return;
    }
    handleBackendEvent(event);
  }

  function flushPendingEvents() {
    const pending = state.pendingEvents.splice(0);
    for (const event of pending) {
      handleBackendEvent(event);
    }
  }

  function resetMetrics() {
    state.metrics.speedBps = 0;
    state.metrics.etaSeconds = null;
    state.metrics.lastSpeedBps = 0;
    state.metrics.lastEtaSeconds = null;
    resetSpeedHistory();
  }

  function buildSmoothSvgPath(points) {
    if (points.length === 0) {
      return "";
    }
    const first = points[0];
    if (points.length === 1) {
      return `M${first.x.toFixed(2)} ${first.y.toFixed(2)}`;
    }
    let path = `M${first.x.toFixed(2)} ${first.y.toFixed(2)}`;
    for (let index = 0; index < points.length - 1; index += 1) {
      const previous = index === 0 ? points[index] : points[index - 1];
      const current = points[index];
      const next = points[index + 1];
      const afterNext = index + 2 < points.length ? points[index + 2] : next;
      const control1X = current.x + (next.x - previous.x) / 6;
      const control1Y = current.y + (next.y - previous.y) / 6;
      const control2X = next.x - (afterNext.x - current.x) / 6;
      const control2Y = next.y - (afterNext.y - current.y) / 6;
      path +=
        " C" +
        control1X.toFixed(2) +
        " " +
        control1Y.toFixed(2) +
        " " +
        control2X.toFixed(2) +
        " " +
        control2Y.toFixed(2) +
        " " +
        next.x.toFixed(2) +
        " " +
        next.y.toFixed(2);
    }
    return path;
  }

  function renderSpeedHistory() {
    if (state.uiSuspended) {
      state.dashboardDirty = true;
      return;
    }
    if (!els.speedHistoryLine || !els.speedHistoryArea) {
      return;
    }
    const points = state.speedHistory;
    const peak = points.length > 0 ? Math.max(...points) : 0;
    const average =
      points.length > 0 ? points.reduce((sum, value) => sum + value, 0) / points.length : 0;
    const current = points.length > 0 ? points[points.length - 1] : 0;

    setText(els.speedHistoryCurrent, formatSpeed(Math.round(current)));
    setText(els.speedHistoryPeak, formatSpeed(Math.round(peak)));
    setText(els.speedHistoryAverage, formatSpeed(Math.round(average)));

    const baseline = SPEED_CHART_BASELINE;
    if (points.length === 0) {
      setAttr(els.speedHistoryLine, "d", `M0 ${baseline} L${SPEED_CHART_WIDTH} ${baseline}`);
      setAttr(
        els.speedHistoryArea,
        "d",
        `M0 ${baseline} L${SPEED_CHART_WIDTH} ${baseline} L${SPEED_CHART_WIDTH} ${baseline} L0 ${baseline} Z`
      );
      return;
    }

    const maxValue = peak > 0 ? peak : 1;
    const totalSlots = SPEED_HISTORY_LIMIT - 1;
    const coords = points.map((value, index) => {
      const slot = totalSlots - (points.length - 1 - index);
      const x = (slot / totalSlots) * SPEED_CHART_WIDTH;
      const y = baseline - (value / maxValue) * (baseline - SPEED_CHART_TOP);
      return { x, y };
    });
    const linePoints =
      coords[0].x > 0.01 ? [{ x: 0, y: baseline }, ...coords] : coords;
    const linePath = buildSmoothSvgPath(linePoints);
    const areaPath =
      linePath +
      " L" +
      SPEED_CHART_WIDTH +
      " " +
      baseline +
      " L" +
      linePoints[0].x.toFixed(2) +
      " " +
      baseline +
      " Z";

    setAttr(els.speedHistoryLine, "d", linePath);
    setAttr(els.speedHistoryArea, "d", areaPath);
  }

  function resetSpeedHistory() {
    if (state.speedHistory.length > 0) {
      state.speedHistory = [];
    }
    renderSpeedHistory();
  }

  function recordSpeedHistory(speedBps) {
    const value = Number.isFinite(speedBps) ? Math.max(0, speedBps) : 0;
    state.speedHistory.push(value);
    if (state.speedHistory.length > SPEED_HISTORY_LIMIT) {
      state.speedHistory.splice(0, state.speedHistory.length - SPEED_HISTORY_LIMIT);
    }
    renderSpeedHistory();
  }

  function applyMetricsUpdated(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const rawSpeed = Number(payload.speedBps);
    const speed = Number.isFinite(rawSpeed) ? Math.max(0, rawSpeed) : 0;
    let eta = null;
    if (payload.etaSeconds !== null && payload.etaSeconds !== undefined) {
      const parsedEta = Number(payload.etaSeconds);
      if (Number.isFinite(parsedEta) && parsedEta >= 0) {
        eta = Math.ceil(parsedEta);
      }
    }
    const rawActive = Number(payload.activeCount);
    const activeCount = Number.isFinite(rawActive) ? Math.max(0, rawActive) : null;

    if (state.control !== "running" || activeCount === 0) {
      resetMetrics();
      updateDashboard();
      return;
    }

    if (speed > 0) {
      state.metrics.speedBps = speed;
      state.metrics.lastSpeedBps = speed;
    } else {
      state.metrics.speedBps = 0;
    }
    if (eta !== null) {
      state.metrics.etaSeconds = eta;
      state.metrics.lastEtaSeconds = eta;
    } else {
      state.metrics.etaSeconds = null;
    }
    const chartSpeed = speed > 0 ? speed : state.metrics.lastSpeedBps;
    recordSpeedHistory(chartSpeed);
    updateDashboard();
  }

  function normalizeResolveJobPayload(payload) {
    if (!payload || typeof payload !== "object") {
      return null;
    }
    const jobIdRaw = payload.job_id !== undefined ? payload.job_id : payload.jobId;
    const jobId = typeof jobIdRaw === "string" ? jobIdRaw.trim() : "";
    if (!jobId) {
      return null;
    }
    const phaseRaw = typeof payload.phase === "string" ? payload.phase.trim().toLowerCase() : "";
    if (!["started", "progress", "finished", "error"].includes(phaseRaw)) {
      return null;
    }
    const targetRaw = payload.target_view !== undefined ? payload.target_view : payload.targetView;
    const targetView =
      String(targetRaw || "")
        .trim()
        .toLowerCase() === "grabber"
        ? "grabber"
        : "downloads";
    const message = typeof payload.message === "string" ? payload.message.trim() : "";
    const itemsRaw = payload.items_found !== undefined ? payload.items_found : payload.itemsFound;
    const itemsFound =
      typeof itemsRaw === "number" && Number.isFinite(itemsRaw) && itemsRaw >= 0
        ? Math.round(itemsRaw)
        : null;
    return { jobId, phase: phaseRaw, targetView, message, itemsFound };
  }

  function formatResolveJobText(job, activeCount) {
    if (activeCount > 1) {
      return t("resolver.analyzingMany", { count: activeCount });
    }
    const label = job && job.message ? job.message : t("resolver.defaultLabel");
    let text = t("resolver.analyzing", { label });
    if (job && job.itemsFound !== null) {
      const itemsText =
        job.itemsFound === 1
          ? t("resolver.itemOne")
          : t("resolver.itemsMany", { count: job.itemsFound });
      text += " · " + itemsText;
    }
    return text;
  }

  function renderResolveProgressUi() {
    const jobs = Array.from(state.resolveJobs.values());
    const activeCount = jobs.length;
    if (els.resolvePill) {
      setHidden(els.resolvePill, activeCount === 0);
      if (activeCount > 0) {
        const latest = jobs[jobs.length - 1];
        const text = formatResolveJobText(latest, activeCount);
        setText(els.resolvePillText, text);
        setAttr(els.resolvePill, "aria-label", text);
      } else {
        setText(els.resolvePillText, "");
      }
    }
    for (const [view, banner, textElement] of [
      ["grabber", els.resolveBannerGrabber, els.resolveBannerGrabberText],
      ["downloads", els.resolveBannerDownloads, els.resolveBannerDownloadsText],
    ]) {
      if (!banner) {
        continue;
      }
      const viewJobs = jobs.filter((job) => job.targetView === view);
      const show = viewJobs.length > 0;
      setHidden(banner, !show);
      if (show) {
        const latest = viewJobs[viewJobs.length - 1];
        setText(textElement, formatResolveJobText(latest, viewJobs.length));
      } else {
        setText(textElement, "");
      }
    }
  }

  function handleResolveProgressEvent(payload) {
    const job = normalizeResolveJobPayload(payload);
    if (!job) {
      return;
    }
    if (job.phase === "finished" || job.phase === "error") {
      state.resolveJobs.delete(job.jobId);
    } else {
      const previous = state.resolveJobs.get(job.jobId);
      state.resolveJobs.set(job.jobId, {
        jobId: job.jobId,
        targetView: job.targetView,
        message: job.message || (previous ? previous.message : ""),
        itemsFound:
          job.itemsFound !== null
            ? job.itemsFound
            : previous && previous.itemsFound !== undefined
              ? previous.itemsFound
              : null,
      });
    }
    renderResolveProgressUi();
  }

  function handleResolvePillClick() {
    const jobs = Array.from(state.resolveJobs.values());
    if (jobs.length === 0) {
      return;
    }
    const latest = jobs[jobs.length - 1];
    showView(latest.targetView === "grabber" ? "linkgrabber" : "downloads");
  }

  async function handleResolveCancel(targetView) {
    const jobs = Array.from(state.resolveJobs.values()).filter(
      (job) => job.targetView === targetView
    );
    if (jobs.length === 0) {
      return;
    }
    const button =
      targetView === "grabber"
        ? els.resolveBannerGrabberCancel
        : els.resolveBannerDownloadsCancel;
    if (button) {
      button.disabled = true;
    }
    try {
      for (const job of jobs) {
        const found = await invoke("cancel_resolve_job", { jobId: job.jobId });
        if (found !== false) {
          state.resolveJobs.delete(job.jobId);
          renderResolveProgressUi();
        }
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      if (button) {
        button.disabled = false;
      }
      renderResolveProgressUi();
    }
  }

  function handleBackendEvent(event) {
    if (!event) {
      return;
    }
    if (event.type === "resolve-progress") {
      handleResolveProgressEvent(event.payload);
      return;
    }
    if (event.type === "metrics-updated") {
      applyMetricsUpdated(event.payload);
      return;
    }
    if (event.type === "update-progress") {
      handleUpdateProgress(event.payload);
      return;
    }
    if (event.type === "app-update-progress") {
      handleAppUpdateProgress(event.payload);
      return;
    }
    if (event.type === "clipboard-url-detected") {
      handleClipboardUrlDetected(event.payload);
      return;
    }
    if (event.type === "clipboard-auto-enqueue-result") {
      handleClipboardAutoEnqueueResult(event.payload);
      return;
    }
    if (event.type === "linkgrabber-updated") {
      applyLinkGrabberPackages(event.payload && event.payload.packages);
      return;
    }
    if (event.type === "linkgrabber-capture-result") {
      handleLinkGrabberCaptureResult(event.payload);
      return;
    }
    if (event.type === "config-updated") {
      applyPublicConfigUpdate(event.payload);
      return;
    }
    if (event.type === "extraction-progress") {
      handleExtractionProgressEvent(event.payload);
      return;
    }
    if (event.type === "queue-control-updated") {
      state.control = normalizeControl(event.payload);
      syncQueueView();
      updateControls();
      return;
    }
    if (event.type === "queue-updated") {
      const tasks = event.payload && Array.isArray(event.payload.tasks) ? event.payload.tasks : [];
      state.tasks = tasks.filter(isTaskLike);
      // Reconstruye solo los índices en memoria; el DOM se sincroniza en el próximo frame.
      rebuildGroups();
      state.queueSyncPending = true;
      scheduleVisualFlush();
      return;
    }
    if (event.type === "task-delta") {
      applyTaskDeltaEvent(event.payload);
      return;
    }
    if (event.type === "task-progress") {
      applyProgressEvent(event.payload);
      return;
    }
    if (event.type === "window-visibility-changed") {
      applyWindowVisibilityEvent(event.payload);
      return;
    }
    if (event.type === "log") {
      appendLog(event.payload);
    }
  }

  function applyInitialState(initial) {
    const snapshot = initial && typeof initial === "object" ? initial : {};
    state.config = normalizeConfig(snapshot.config);
    state.savedDownloadDir = state.config.downloadDir;
    state.tasks = Array.isArray(snapshot.tasks) ? snapshot.tasks.filter(isTaskLike) : [];
    state.linkPackages = Array.isArray(snapshot.linkPackages) ? snapshot.linkPackages : [];
    state.grabberExpanded.clear();
    state.grabberSelectedIds.clear();
    state.grabberSelectionAnchor = null;
    state.grabberBatchBusy = false;
    state.control = normalizeControl(snapshot.control);
    state.pixivLoggingIn = false;
    state.pixivLoginSaving = false;
    state.pixivLoginError = null;
    state.pixivBrowserOpening = false;
    state.updatingYtDlp = false;
    state.xLoggingIn = false;
    state.xForgetting = false;
    state.xLoginError = null;
    state.xManualSaving = false;
    state.xImportingCookies = false;
    state.accountsXCookiesMessage = "";
    state.accountsXCookiesKey = null;
    state.accountsXCookiesParams = null;
    state.accountsXCookiesError = false;
    state.accountModalProvider = null;
    state.accountModalReturnFocus = null;
    state.taskSpeeds.clear();
    state.selectedTaskIds.clear();
    state.extractionStatus.clear();
    state.extractPasswordTaskId = null;
    state.extractionActionBusy.clear();
    state.pendingLogEntries = [];
    state.downloadsPage = 0;
    state.linkGrabberPage = 0;
    state.deleteTarget = null;
    resetMetrics();
    state.groupCollapsed.clear();

    els.folderInput.value = state.config.downloadDir;
    els.tokenInput.value = "";
    els.youtubeQuality.value = state.config.defaultYoutubeQuality;

    syncQueueView();
    updateLinkGrabberUi();
    updateConfigUi();
    syncPreferencesInputs();
    syncDownloadsSortControls();
    syncDownloadsTypeFilterControl();
  }

  function normalizeConfig(config) {
    const source = config && typeof config === "object" ? config : {};
    const concurrencyRaw = Number(source.maxConcurrentDownloads);
    const concurrency = Number.isFinite(concurrencyRaw)
      ? Math.max(1, Math.min(8, Math.round(concurrencyRaw)))
      : 2;
    const connectionsRaw = Number(source.maxConnectionsPerDownload);
    const connections = Number.isFinite(connectionsRaw)
      ? Math.max(1, Math.min(16, Math.round(connectionsRaw)))
      : 4;
    const speedRaw = Number(source.speedLimitKbps);
    const speedLimit = Number.isFinite(speedRaw) && speedRaw > 0 ? Math.round(speedRaw) : 0;
    const maxExtractRaw = Number(source.maxExtractSizeGb);
    const maxExtractSizeGb = Number.isFinite(maxExtractRaw)
      ? Math.max(1, Math.min(256, Math.round(maxExtractRaw)))
      : 16;
    const archivePasswordsRaw = Number(source.archivePasswordsCount);
    const archivePasswordsCount = Number.isFinite(archivePasswordsRaw) && archivePasswordsRaw > 0
      ? Math.round(archivePasswordsRaw)
      : 0;
    const browserRaw =
      typeof source.youtubeCookiesBrowser === "string"
        ? source.youtubeCookiesBrowser.trim().toLowerCase()
        : "";
    const browser = ["edge", "chrome", "firefox", "brave"].includes(browserRaw)
      ? browserRaw
      : "";
    const qualityRaw =
      typeof source.defaultYoutubeQuality === "string"
        ? source.defaultYoutubeQuality.trim().toLowerCase()
        : "best";
    const defaultYoutubeQuality = ["best", "1080", "720", "audio"].includes(qualityRaw)
      ? qualityRaw
      : "best";
    const audioFormatRaw =
      typeof source.audioFormat === "string" ? source.audioFormat.trim().toLowerCase() : "mp3";
    const audioFormat = AUDIO_FORMATS.includes(audioFormatRaw) ? audioFormatRaw : "mp3";
    const audioQualityRaw =
      typeof source.audioQuality === "string" ? source.audioQuality.trim().toLowerCase() : "best";
    const audioQuality = AUDIO_QUALITIES.includes(audioQualityRaw) ? audioQualityRaw : "best";
    return {
      downloadDir: typeof source.downloadDir === "string" ? source.downloadDir : "",
      hasPixivToken: Boolean(source.hasPixivToken),
      hasXSession: Boolean(source.hasXSession),
      maxConcurrentDownloads: concurrency,
      maxConnectionsPerDownload: connections,
      speedLimitKbps: speedLimit,
      autoExtract: Boolean(source.autoExtract),
      deleteAfterExtract: Boolean(source.deleteAfterExtract),
      createExtractSubfolder: source.createExtractSubfolder !== false,
      maxExtractSizeGb,
      archivePasswordsCount,
      organizeByPlatform: source.organizeByPlatform !== false,
      minimizeToTray: source.minimizeToTray !== false,
      clipboardMonitor: Boolean(source.clipboardMonitor),
      clipboardAutoEnqueue: source.clipboardAutoEnqueue !== false,
      notificationsEnabled: source.notificationsEnabled !== false,
      defaultYoutubeQuality,
      audioFormat,
      audioQuality,
      embedMetadata: source.embedMetadata !== false,
      embedThumbnail: source.embedThumbnail !== false,
      youtubeCookiesBrowser: browser,
      startWithWindows: Boolean(source.startWithWindows),
      autoCheckUpdates: source.autoCheckUpdates !== false,
      updateChannel: normalizeUpdateChannel(source.updateChannel),
      language: normalizeLanguageSetting(source.language),
    };
  }

  function normalizeControl(value) {
    return typeof value === "string" && CONTROLS.includes(value) ? value : "running";
  }

  function isTaskLike(task) {
    return Boolean(task) && typeof task === "object" && typeof task.id === "string";
  }

  /* ---------------------------------------------------------------------
     Eventos estáticos
     --------------------------------------------------------------------- */

  function bindStaticEvents() {
    els.urlForm.addEventListener("submit", handleAddSubmit);
    els.urlInput.addEventListener("input", handleUrlInput);

    els.configForm.addEventListener("submit", handleConfigSubmit);
    for (const input of [
      els.folderInput,
      els.prefMaxConcurrent,
      els.prefMaxConnections,
      els.prefSpeedLimit,
      els.prefAutoExtract,
      els.prefCreateExtractSubfolder,
      els.prefDeleteAfterExtract,
      els.prefMaxExtractSize,
      els.prefYoutubeQuality,
      els.prefAudioFormat,
      els.prefAudioQuality,
      els.prefEmbedMetadata,
      els.prefEmbedThumbnail,
      els.prefOrganize,
      els.prefMinimizeTray,
      els.prefNotifications,
      els.prefAutoUpdates,
      els.prefClipboard,
      els.prefStartWindows,
      els.prefClipboardMode,
    ]) {
      if (input) {
        input.addEventListener("input", updateConfigUi);
        input.addEventListener("change", updateConfigUi);
      }
    }
    if (els.prefLanguage) {
      els.prefLanguage.addEventListener("change", handleLanguageChange);
    }
    if (els.downloadsTypeFilter) {
      els.downloadsTypeFilter.addEventListener("change", handleDownloadsTypeFilterChange);
    }
    for (const tab of document.querySelectorAll(".library-tab")) {
      tab.addEventListener("click", () => {
        setLibraryTab(tab.dataset.libraryTab || "all");
      });
    }
    if (els.librarySearchInput) {
      els.librarySearchInput.addEventListener("input", handleLibrarySearchInput);
    }
    if (els.librarySearchClear) {
      els.librarySearchClear.addEventListener("click", handleLibrarySearchClear);
    }
    if (els.libraryRefreshBtn) {
      els.libraryRefreshBtn.addEventListener("click", handleLibraryRefresh);
    }
    if (els.libraryPrevPage) {
      els.libraryPrevPage.addEventListener("click", () => changeLibraryPage(-1));
    }
    if (els.libraryNextPage) {
      els.libraryNextPage.addEventListener("click", () => changeLibraryPage(1));
    }
    if (els.libraryPlayAllBtn) {
      els.libraryPlayAllBtn.addEventListener("click", () => playLibraryAudioQueue(false));
    }
    if (els.libraryShuffleAllBtn) {
      els.libraryShuffleAllBtn.addEventListener("click", () => playLibraryAudioQueue(true));
    }
    if (els.downloadsSortSelect) {
      els.downloadsSortSelect.addEventListener("change", handleDownloadsSortKeyChange);
    }
    if (els.downloadsSortDirection) {
      els.downloadsSortDirection.addEventListener("click", handleDownloadsSortDirectionToggle);
    }
    if (els.statusMaxConcurrent) {
      els.statusMaxConcurrent.addEventListener("change", handleRuntimeLimitControlChange);
    }
    if (els.statusMaxConnections) {
      els.statusMaxConnections.addEventListener("change", handleRuntimeLimitControlChange);
    }
    if (els.statusSpeedToggle) {
      els.statusSpeedToggle.addEventListener("click", handleSpeedLimitToggle);
    }
    if (els.statusSpeedValue) {
      els.statusSpeedValue.addEventListener("change", handleRuntimeLimitControlChange);
    }
    if (els.statusSpeedUnit) {
      els.statusSpeedUnit.addEventListener("change", handleSpeedUnitChange);
    }
    if (els.aboutKofiBtn) {
      els.aboutKofiBtn.addEventListener("click", handleOpenKofi);
    }
    els.browseBtn.addEventListener("click", handleBrowse);
    els.importUrlsBtn.addEventListener("click", () => {
      if (els.urlsFileInput) {
        els.urlsFileInput.value = "";
        els.urlsFileInput.click();
      }
    });
    els.urlsFileInput.addEventListener("change", handleImportUrlsFile);
    els.sendToGrabberBtn.addEventListener("click", handleSendToGrabber);
    els.grabberStartAllBtn.addEventListener("click", handleStartAllGrabber);
    els.grabberClearBtn.addEventListener("click", handleClearGrabber);
    if (els.grabberSelectAllCheckbox) {
      els.grabberSelectAllCheckbox.addEventListener("change", handleGrabberSelectAllChange);
    }
    if (els.grabberStartSelectedBtn) {
      els.grabberStartSelectedBtn.addEventListener("click", () => {
        void handleStartSelectedGrabber();
      });
    }
    if (els.grabberRemoveSelectedBtn) {
      els.grabberRemoveSelectedBtn.addEventListener("click", () => {
        void handleRemoveSelectedGrabber();
      });
    }
    if (els.grabberClearSelectionBtn) {
      els.grabberClearSelectionBtn.addEventListener("click", clearGrabberSelection);
    }
    els.aboutCheckUpdatesBtn.addEventListener("click", handleCheckUpdates);
    if (els.aboutChannelStable) {
      els.aboutChannelStable.addEventListener("click", () =>
        handleUpdateChannelChange("stable")
      );
    }
    if (els.aboutChannelBeta) {
      els.aboutChannelBeta.addEventListener("click", () =>
        handleUpdateChannelChange("beta")
      );
    }
    els.aboutWhatsNewBtn.addEventListener("click", () => openExternalUrl(GITHUB_RELEASES_URL));
    els.aboutQuitBtn.addEventListener("click", handleQuitApp);
    els.aboutOpenReleaseBtn.addEventListener("click", handleOpenUpdateRelease);
    els.aboutOpenRepoBtn.addEventListener("click", () => openExternalUrl(GITHUB_REPO_URL));
    els.aboutOpenIssuesBtn.addEventListener("click", () => openExternalUrl(GITHUB_ISSUES_URL));
    els.aboutOpenReleasesBtn.addEventListener("click", () => openExternalUrl(GITHUB_RELEASES_URL));
    els.aboutCopyDiagnosticsBtn.addEventListener("click", handleCopyDiagnostics);
    els.aboutShowLicenseBtn.addEventListener("click", handleToggleLicense);
    if (els.updateBannerOpen) {
      els.updateBannerOpen.addEventListener("click", handleUpdateBannerOpen);
    }
    if (els.updateBannerInstall) {
      els.updateBannerInstall.addEventListener("click", handleInstallLiveUpdate);
    }
    if (els.updateBannerDismiss) {
      els.updateBannerDismiss.addEventListener("click", handleUpdateBannerDismiss);
    }
    if (els.aboutInstallUpdateBtn) {
      els.aboutInstallUpdateBtn.addEventListener("click", handleInstallLiveUpdate);
    }
    if (els.updatePillBtn) {
      els.updatePillBtn.addEventListener("click", openUpdateModal);
    }
    if (els.updateModalClose) {
      els.updateModalClose.addEventListener("click", closeUpdateModal);
    }
    if (els.updateModalLater) {
      els.updateModalLater.addEventListener("click", closeUpdateModal);
    }
    if (els.updateModalGithub) {
      els.updateModalGithub.addEventListener("click", handleOpenUpdateRelease);
    }
    if (els.updateModalInstall) {
      els.updateModalInstall.addEventListener("click", handleInstallLiveUpdate);
    }
    if (els.updateModal) {
      els.updateModal.addEventListener("click", (event) => {
        if (event.target === els.updateModal) {
          closeUpdateModal();
        }
      });
    }
    if (els.aboutOpenGplLink) {
      els.aboutOpenGplLink.addEventListener("click", (event) => {
        event.preventDefault();
        openExternalUrl(GPL_LICENSE_URL);
      });
    }
    els.openDownloadsFolderBtn.addEventListener("click", handleOpenDownloadsFolder);
    if (els.clearThumbnailCacheBtn) {
      els.clearThumbnailCacheBtn.addEventListener("click", handleClearThumbnailCache);
    }
    els.saveTokenBtn.addEventListener("click", handleSavePixivToken);
    els.forgetTokenBtn.addEventListener("click", handleForgetToken);
    els.accountsPixivBrowserBtn.addEventListener("click", handlePixivBrowserLogin);
    els.accountsPixivLoginBtn.addEventListener("click", handlePixivLogin);
    if (els.accountsPixivDisconnectBtn) {
      els.accountsPixivDisconnectBtn.addEventListener("click", handleForgetToken);
    }
    els.accountsXLoginBtn.addEventListener("click", handleXLogin);
    els.accountsXForgetBtn.addEventListener("click", handleXForget);
    if (els.accountsXDisconnectBtn) {
      els.accountsXDisconnectBtn.addEventListener("click", handleXForget);
    }
    els.accountsXSaveCookiesBtn.addEventListener("click", handleAccountsXSaveCookies);
    els.accountsXImportCookiesBtn.addEventListener("click", () => {
      if (els.accountsXCookiesFile) {
        els.accountsXCookiesFile.value = "";
        els.accountsXCookiesFile.click();
      }
    });
    els.accountsXCookiesFile.addEventListener("change", handleAccountsXImportCookies);
    els.accountsYoutubeBrowser.addEventListener("change", handleYoutubeBrowserChange);
    els.updateYtdlpBtn.addEventListener("click", handleUpdateYtDlp);
    if (els.accountsYtdlpUpdateBtn) {
      els.accountsYtdlpUpdateBtn.addEventListener("click", handleUpdateYtDlp);
    }
    for (const button of document.querySelectorAll("[data-account-configure]")) {
      button.addEventListener("click", () => {
        openAccountConfigModal(button.dataset.accountConfigure || "");
      });
    }
    if (els.accountConfigModal) {
      els.accountConfigModal.addEventListener("click", (event) => {
        if (event.target === els.accountConfigModal) {
          closeAccountConfigModal();
        }
      });
    }
    if (els.accountConfigClose) {
      els.accountConfigClose.addEventListener("click", closeAccountConfigModal);
    }
    if (els.youtubeQuality) {
      els.youtubeQuality.addEventListener("change", () => {
        state.qualityUserOverride = true;
        updateAudioOptionsRow();
      });
    }

    els.pauseBtn.addEventListener("click", handlePauseResume);
    els.retryBtn.addEventListener("click", handleRetryFailed);
    els.clearBtn.addEventListener("click", handleClearCompleted);
    if (els.stopBtn) {
      els.stopBtn.addEventListener("click", handleStopQueue);
    }
    for (const pill of els.filterPills) {
      pill.addEventListener("click", () => {
        setFilter(pill.dataset.filter || "all");
      });
    }
    if (els.queueSearchInput) {
      els.queueSearchInput.addEventListener("input", handleSearchInput);
    }
    if (els.queueSearchClear) {
      els.queueSearchClear.addEventListener("click", handleClearSearch);
    }
    if (els.selectAllCheckbox) {
      els.selectAllCheckbox.addEventListener("change", handleSelectAllChange);
    }
    if (els.batchPauseBtn) {
      els.batchPauseBtn.addEventListener("click", handleBatchPause);
    }
    if (els.batchResumeBtn) {
      els.batchResumeBtn.addEventListener("click", handleBatchResume);
    }
    if (els.batchCancelBtn) {
      els.batchCancelBtn.addEventListener("click", handleBatchCancel);
    }
    if (els.batchDeleteBtn) {
      els.batchDeleteBtn.addEventListener("click", handleBatchDelete);
    }
    if (els.batchClearBtn) {
      els.batchClearBtn.addEventListener("click", clearSelection);
    }
    if (els.deleteModal) {
      els.deleteModal.addEventListener("click", (event) => {
        if (event.target === els.deleteModal) {
          closeDeleteModal();
        }
      });
    }
    if (els.deleteModalClose) {
      els.deleteModalClose.addEventListener("click", closeDeleteModal);
    }
    if (els.deleteCancelBtn) {
      els.deleteCancelBtn.addEventListener("click", closeDeleteModal);
    }
    if (els.deleteConfirmBtn) {
      els.deleteConfirmBtn.addEventListener("click", handleConfirmDelete);
    }
    if (els.addArchivePasswordBtn) {
      els.addArchivePasswordBtn.addEventListener("click", handleAddArchivePassword);
    }
    if (els.clearArchivePasswordsBtn) {
      els.clearArchivePasswordsBtn.addEventListener("click", handleClearArchivePasswords);
    }
    if (els.prefArchivePasswordInput) {
      els.prefArchivePasswordInput.addEventListener("keydown", (event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          void handleAddArchivePassword();
        }
      });
    }
    if (els.extractPasswordModal) {
      els.extractPasswordModal.addEventListener("click", (event) => {
        if (event.target === els.extractPasswordModal) {
          closeExtractPasswordModal();
        }
      });
    }
    if (els.extractPasswordClose) {
      els.extractPasswordClose.addEventListener("click", closeExtractPasswordModal);
    }
    if (els.extractPasswordCancel) {
      els.extractPasswordCancel.addEventListener("click", closeExtractPasswordModal);
    }
    if (els.extractPasswordConfirm) {
      els.extractPasswordConfirm.addEventListener("click", handleExtractPasswordConfirm);
    }
    if (els.extractPasswordInput) {
      els.extractPasswordInput.addEventListener("keydown", (event) => {
        if (event.key === "Enter") {
          event.preventDefault();
          void handleExtractPasswordConfirm();
        }
      });
    }

    els.clearLogBtn.addEventListener("click", handleClearLog);

    for (const item of els.navItems) {
      item.addEventListener("click", () => {
        showView(item.dataset.view || "dashboard");
      });
    }
    els.newDownloadBtn.addEventListener("click", openNewDownloadModal);
    if (els.omnibarForm) {
      els.omnibarForm.addEventListener("submit", handleOmnibarSubmit);
    }
    if (els.omnibarTargetGrabber) {
      els.omnibarTargetGrabber.addEventListener("click", () => setOmnibarTarget("grabber"));
    }
    if (els.omnibarTargetDownloads) {
      els.omnibarTargetDownloads.addEventListener("click", () => setOmnibarTarget("downloads"));
    }
    if (els.searchSourceYoutube) {
      els.searchSourceYoutube.addEventListener("click", () =>
        handleSearchSourceChange("youtube")
      );
    }
    if (els.searchSourceSoundcloud) {
      els.searchSourceSoundcloud.addEventListener("click", () =>
        handleSearchSourceChange("soundcloud")
      );
    }
    if (els.searchPanelClose) {
      els.searchPanelClose.addEventListener("click", closeSearchPanel);
    }
    els.modalCloseBtn.addEventListener("click", closeNewDownloadModal);
    els.modalConfigBtn.addEventListener("click", () => {
      closeNewDownloadModal();
      showView("config");
    });
    els.newDownloadModal.addEventListener("click", (event) => {
      if (event.target === els.newDownloadModal) {
        closeNewDownloadModal();
      }
    });
    els.dashOpenLog.addEventListener("click", () => {
      showView("log");
    });
    document.addEventListener("keydown", handleGlobalKeydown);
    document.addEventListener("pointerdown", handleDocumentPointerDown);
    if (els.resolvePill) {
      els.resolvePill.addEventListener("click", handleResolvePillClick);
    }
    if (els.resolveBannerGrabberCancel) {
      els.resolveBannerGrabberCancel.addEventListener("click", () => {
        void handleResolveCancel("grabber");
      });
    }
    if (els.resolveBannerDownloadsCancel) {
      els.resolveBannerDownloadsCancel.addEventListener("click", () => {
        void handleResolveCancel("downloads");
      });
    }

    if (els.themeToggle) {
      els.themeToggle.addEventListener("click", handleThemeToggle);
    }
    if (els.prefTheme) {
      els.prefTheme.addEventListener("change", handleThemePreferenceChange);
    }
    if (els.downloadsPrevPage) {
      els.downloadsPrevPage.addEventListener("click", () => changeDownloadsPage(-1));
    }
    if (els.downloadsNextPage) {
      els.downloadsNextPage.addEventListener("click", () => changeDownloadsPage(1));
    }
    if (els.grabberPrevPage) {
      els.grabberPrevPage.addEventListener("click", () => changeLinkGrabberPage(-1));
    }
    if (els.grabberNextPage) {
      els.grabberNextPage.addEventListener("click", () => changeLinkGrabberPage(1));
    }
    document.addEventListener("visibilitychange", updateUiSuspension);
    initTheme();
  }

  function normalizeThemePreference(value) {
    return value === "light" || value === "dark" ? value : "system";
  }

  function getSystemTheme() {
    if (typeof window.matchMedia !== "function") {
      return "light";
    }
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }

  function getStoredThemePreference() {
    return normalizeThemePreference(readStorageValue(THEME_STORAGE_KEY));
  }

  function resolveThemePreference(preference) {
    const normalized = normalizeThemePreference(preference);
    return normalized === "system" ? getSystemTheme() : normalized;
  }

  function currentTheme() {
    return document.documentElement.dataset.theme === "dark" ? "dark" : "light";
  }

  function applyTheme(theme) {
    const normalized = theme === "dark" ? "dark" : "light";
    document.documentElement.dataset.theme = normalized;
    updateThemeLabel();
    return normalized;
  }

  function applyThemePreference(preference, persist) {
    const normalized = normalizeThemePreference(preference);
    state.themePreference = normalized;
    if (persist) {
      writeStorageValue(THEME_STORAGE_KEY, normalized);
    }
    applyTheme(resolveThemePreference(normalized));
  }

  function handleThemeToggle() {
    const next = currentTheme() === "dark" ? "light" : "dark";
    applyThemePreference(next, true);
  }

  function handleThemePreferenceChange() {
    if (!els.prefTheme) {
      return;
    }
    applyThemePreference(els.prefTheme.value, true);
  }

  function initTheme() {
    applyThemePreference(getStoredThemePreference(), false);
    if (typeof window.matchMedia !== "function") {
      return;
    }
    const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
    const handleSystemChange = () => {
      if (state.themePreference === "system") {
        applyTheme(getSystemTheme());
      }
    };
    if (typeof darkQuery.addEventListener === "function") {
      darkQuery.addEventListener("change", handleSystemChange);
    } else if (typeof darkQuery.addListener === "function") {
      darkQuery.addListener(handleSystemChange);
    }
  }

  function updateThemeLabel() {
    const dark = currentTheme() === "dark";
    const label = dark ? t("common.dark") : t("common.light");
    if (els.themeLabel) {
      els.themeLabel.textContent = label;
    }
    if (els.themeToggle) {
      els.themeToggle.setAttribute("aria-pressed", dark ? "true" : "false");
      els.themeToggle.setAttribute("title", t("common.themeToggle"));
      els.themeToggle.setAttribute("aria-label", t("common.themeToggleAria", { theme: label }));
      els.themeToggle.dataset.theme = currentTheme();
    }
    if (els.prefTheme) {
      const preference = normalizeThemePreference(state.themePreference);
      if (els.prefTheme.value !== preference) {
        els.prefTheme.value = preference;
      }
    }
  }

  function isDocumentHidden() {
    return typeof document.hidden === "boolean" && document.hidden;
  }

  function applyWindowVisibilityEvent(payload) {
    let visible = true;
    if (typeof payload === "boolean") {
      visible = payload;
    } else if (
      payload &&
      typeof payload === "object" &&
      typeof payload.visible === "boolean"
    ) {
      visible = payload.visible;
    }
    state.windowHiddenByTray = !visible;
    updateUiSuspension();
  }

  function updateUiSuspension() {
    const suspended = Boolean(isDocumentHidden() || state.windowHiddenByTray);
    if (state.uiSuspended === suspended) {
      return;
    }
    state.uiSuspended = suspended;
    document.documentElement.classList.toggle("is-ui-suspended", suspended);
    if (suspended) {
      if (state.visualFrame !== null) {
        window.cancelAnimationFrame(state.visualFrame);
        state.visualFrame = null;
      }
      state.dashboardDirty = true;
      return;
    }
    resumeVisualUpdatesFromSuspension();
  }

  function resumeVisualUpdatesFromSuspension() {
    if (state.uiSuspended) {
      return;
    }
    const hadPendingVisuals =
      state.queueSyncPending ||
      state.pendingProgressTasks.size > 0 ||
      state.pendingProgressGroups.size > 0;
    state.dashboardDirty = false;
    if (hadPendingVisuals) {
      flushVisualUpdates();
    }
    if (state.grabberDirty) {
      updateLinkGrabberUi();
    }
    flushPendingLogs();
    updateQueueSummary();
    updateFilterCounts();
    updateControls();
    updateDashboard();
    renderSpeedHistory();
    updateDashboardRecent();
    updateLogMeta();
    updateLiveUpdateProgressUi();
    updateSelectionUi();
  }

  function disableInterface() {
    const controls = [
      els.addBtn,
      els.browseBtn,
      els.saveConfigBtn,
      els.forgetTokenBtn,
      els.saveTokenBtn,
      els.accountsPixivBrowserBtn,
      els.accountsPixivLoginBtn,
      els.accountsPixivConfigBtn,
      els.accountsPixivDisconnectBtn,
      els.accountsXLoginBtn,
      els.accountsXForgetBtn,
      els.accountsXConfigBtn,
      els.accountsXDisconnectBtn,
      els.accountsYoutubeConfigBtn,
      els.accountsXSaveCookiesBtn,
      els.accountsXImportCookiesBtn,
      els.updateYtdlpBtn,
      els.accountsYtdlpUpdateBtn,
      els.newDownloadBtn,
      els.pauseBtn,
      els.retryBtn,
      els.clearBtn,
      els.stopBtn,
      els.batchPauseBtn,
      els.batchResumeBtn,
      els.batchCancelBtn,
      els.batchDeleteBtn,
      els.batchClearBtn,
      els.selectAllCheckbox,
    ];
    for (const control of controls) {
      if (control) {
        control.disabled = true;
      }
    }
    for (const pill of els.filterPills) {
      pill.disabled = true;
    }
    for (const item of els.navItems) {
      item.disabled = true;
    }
    if (els.urlInput) {
      els.urlInput.disabled = true;
    }
    if (els.tokenInput) {
      els.tokenInput.disabled = true;
    }
    for (const button of document.querySelectorAll("[data-account-configure]")) {
      button.disabled = true;
    }
    if (els.folderInput) {
      els.folderInput.disabled = true;
    }
  }

  /* ---------------------------------------------------------------------
     Navegación por paneles y modal de nueva descarga
     --------------------------------------------------------------------- */

  const VIEW_META = {
    dashboard: { titleKey: "nav.titleDashboard", subtitleKey: "nav.subtitleDashboard" },
    linkgrabber: { titleKey: "nav.titleLinkgrabber", subtitleKey: "nav.subtitleLinkgrabber" },
    downloads: { titleKey: "nav.titleDownloads", subtitleKey: "nav.subtitleDownloads" },
    library: { titleKey: "nav.titleLibrary", subtitleKey: "nav.subtitleLibrary" },
    log: { titleKey: "nav.titleLog", subtitleKey: "nav.subtitleLog" },
    accounts: { titleKey: "nav.titleAccounts", subtitleKey: "nav.subtitleAccounts" },
    config: { titleKey: "nav.titleConfig", subtitleKey: "nav.subtitleConfig" },
    about: { titleKey: "nav.titleAbout", subtitleKey: "nav.subtitleAbout" },
  };

  function showView(view) {
    if (!hasOwn(VIEW_META, view)) {
      return false;
    }
    if (state.searchOpen && state.activeView !== view) {
      closeSearchPanel();
    }
    if (view !== "accounts" && isAccountConfigModalOpen()) {
      closeAccountConfigModal();
    }
    const previousView = state.activeView;
    state.activeView = view;
    for (const panel of els.viewPanels) {
      panel.hidden = panel.dataset.viewPanel !== view;
    }
    for (const item of els.navItems) {
      const active = item.dataset.view === view;
      item.classList.toggle("is-active", active);
      if (active) {
        item.setAttribute("aria-current", "page");
      } else {
        item.removeAttribute("aria-current");
      }
    }
    els.viewTitle.textContent = t(VIEW_META[view].titleKey);
    els.viewSubtitle.textContent = t(VIEW_META[view].subtitleKey);
    els.mainBody.classList.toggle("is-console", view === "log");
    els.mainBody.scrollTop = 0;
    if (view === "library") {
      ensureLibraryLoaded();
    } else if (previousView === "library") {
      teardownLibraryView();
    }
    if (view === "about") {
      updateAboutUi();
    }
    if (view === "log") {
      scrollLogsToBottom();
    }
    return true;
  }

  const ACCOUNT_PROVIDER_NAMES = {
    pixiv: "accounts.pixivName",
    x: "accounts.xName",
    youtube: "accounts.youtubeName",
  };

  function isAccountConfigModalOpen() {
    return Boolean(els.accountConfigModal) && !els.accountConfigModal.hidden;
  }

  function clearAccountSensitiveInputs() {
    if (els.tokenInput) {
      els.tokenInput.value = "";
    }
    if (els.accountsXAuthToken) {
      els.accountsXAuthToken.value = "";
    }
    if (els.accountsXCt0) {
      els.accountsXCt0.value = "";
    }
  }

  function setAccountConfigProvider(provider) {
    const active = hasOwn(ACCOUNT_PROVIDER_NAMES, provider) ? provider : "";
    state.accountModalProvider = active || null;
    for (const section of document.querySelectorAll("[data-account-section]")) {
      section.hidden = section.dataset.accountSection !== active;
    }
    if (els.accountConfigTitle) {
      els.accountConfigTitle.textContent = active
        ? t("accounts.modalTitle", { provider: t(ACCOUNT_PROVIDER_NAMES[active]) })
        : t("accounts.configure");
    }
  }

  function focusAccountConfigModal() {
    const provider = state.accountModalProvider;
    const section = provider
      ? document.querySelector('[data-account-section="' + provider + '"]')
      : null;
    const target =
      (section &&
        section.querySelector(
          "input:not([type='hidden']):not([disabled]), select:not([disabled]), button:not([hidden]):not([disabled])"
        )) ||
      els.accountConfigClose ||
      els.accountConfigDialog;
    if (target && typeof target.focus === "function") {
      target.focus();
    }
  }

  function openAccountConfigModal(provider) {
    if (!els.accountConfigModal || !hasOwn(ACCOUNT_PROVIDER_NAMES, provider)) {
      return;
    }
    state.accountModalReturnFocus =
      document.activeElement && typeof document.activeElement.focus === "function"
        ? document.activeElement
        : null;
    clearAccountSensitiveInputs();
    setAccountConfigProvider(provider);
    els.accountConfigModal.hidden = false;
    updateAccountsUi();
    updateAccountConfigModalTitle();
    window.requestAnimationFrame(() => {
      focusAccountConfigModal();
    });
  }

  function updateAccountConfigModalTitle() {
    if (!els.accountConfigTitle) {
      return;
    }
    const provider = state.accountModalProvider;
    els.accountConfigTitle.textContent =
      provider && hasOwn(ACCOUNT_PROVIDER_NAMES, provider)
        ? t("accounts.modalTitle", { provider: t(ACCOUNT_PROVIDER_NAMES[provider]) })
        : t("accounts.configure");
  }

  function closeAccountConfigModal() {
    if (!isAccountConfigModalOpen()) {
      return;
    }
    clearAccountSensitiveInputs();
    els.accountConfigModal.hidden = true;
    state.accountModalProvider = null;
    for (const section of document.querySelectorAll("[data-account-section]")) {
      section.hidden = true;
    }
    const returnFocus = state.accountModalReturnFocus;
    state.accountModalReturnFocus = null;
    if (
      returnFocus &&
      returnFocus.isConnected &&
      !returnFocus.disabled &&
      typeof returnFocus.focus === "function"
    ) {
      returnFocus.focus();
    }
  }

  function isModalOpen() {
    return (
      (Boolean(els.newDownloadModal) && !els.newDownloadModal.hidden) ||
      isAccountConfigModalOpen() ||
      isExtractPasswordModalOpen()
    );
  }

  function openNewDownloadModal() {
    if (!els.newDownloadModal) {
      return;
    }
    const wasOpen = isModalOpen();
    els.newDownloadModal.hidden = false;
    updateModalContext();
    if (!wasOpen) {
      window.requestAnimationFrame(() => {
        if (els.urlInput) {
          els.urlInput.focus();
          els.urlInput.select();
        }
      });
    }
  }

  function closeNewDownloadModal() {
    if (!isModalOpen()) {
      return;
    }
    els.newDownloadModal.hidden = true;
    if (els.newDownloadBtn) {
      els.newDownloadBtn.focus();
    }
  }

  function setOmnibarTarget(target) {
    const value = target === "downloads" ? "downloads" : "grabber";
    state.omnibarTarget = value;
    for (const [button, key] of [
      [els.omnibarTargetGrabber, "grabber"],
      [els.omnibarTargetDownloads, "downloads"],
    ]) {
      if (!button) {
        continue;
      }
      const active = key === value;
      button.classList.toggle("is-active", active);
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
  }

  function formatSearchDuration(value) {
    const seconds = Number(value);
    if (!Number.isFinite(seconds) || seconds <= 0) {
      return "";
    }
    const total = Math.round(seconds);
    const hours = Math.floor(total / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const remaining = total % 60;
    if (hours > 0) {
      return (
        hours +
        ":" +
        String(minutes).padStart(2, "0") +
        ":" +
        String(remaining).padStart(2, "0")
      );
    }
    return minutes + ":" + String(remaining).padStart(2, "0");
  }

  function updateSearchSourceButtons() {
    for (const [button, source] of [
      [els.searchSourceYoutube, "youtube"],
      [els.searchSourceSoundcloud, "soundcloud"],
    ]) {
      if (!button) {
        continue;
      }
      const active = state.searchSource === source;
      button.classList.toggle("is-active", active);
      button.setAttribute("aria-pressed", active ? "true" : "false");
    }
  }

  function clearSearchResultsDom() {
    if (!els.searchResults) {
      return;
    }
    releaseThumbnailsIn(els.searchResults);
    els.searchResults.replaceChildren();
  }

  function renderSearchPanel() {
    if (!els.searchPanel) {
      return;
    }
    els.searchPanel.hidden = !state.searchOpen;
    if (!state.searchOpen) {
      return;
    }
    updateSearchSourceButtons();
    if (els.searchStatus) {
      let statusText = "";
      let statusState = "";
      if (state.searchLoading) {
        statusText = t("search.loading", { query: state.searchQuery });
        statusState = "loading";
      } else if (state.searchError) {
        statusText = state.searchError;
        statusState = "error";
      } else if (state.searchResults.length === 0 && state.searchQuery.trim()) {
        statusText = t("search.empty", { query: state.searchQuery });
        statusState = "empty";
      }
      els.searchStatus.hidden = !statusText;
      setText(els.searchStatus, statusText);
      els.searchStatus.dataset.state = statusState;
    }
    if (state.searchLoading || state.searchError || state.searchResults.length === 0) {
      clearSearchResultsDom();
      return;
    }
    renderSearchResults();
  }

  function renderSearchResults() {
    if (!els.searchResults) {
      return;
    }
    clearSearchResultsDom();
    for (const item of state.searchResults) {
      if (!item || typeof item !== "object") {
        continue;
      }
      const row = makeElement("article", "search-result-item");
      const thumbWrap = makeElement("div", "search-result-thumb");
      if (els.thumbFallbackTemplate && els.thumbFallbackTemplate.content) {
        thumbWrap.appendChild(els.thumbFallbackTemplate.content.cloneNode(true));
      }
      const thumb = makeElement("img", "item-thumb");
      thumb.alt = "";
      thumb.loading = "lazy";
      thumb.decoding = "async";
      thumb.hidden = true;
      thumbWrap.appendChild(thumb);
      row.appendChild(thumbWrap);

      const main = makeElement("div", "search-result-main");
      const titleText =
        typeof item.title === "string" && item.title.trim()
          ? item.title.trim()
          : typeof item.id === "string"
            ? item.id
            : "";
      const title = makeElement("p", "search-result-title", titleText);
      title.title = titleText;
      main.appendChild(title);
      const uploader =
        typeof item.uploader === "string" && item.uploader.trim()
          ? item.uploader.trim()
          : t("search.noUploader");
      const duration = formatSearchDuration(
        item.duration_secs !== undefined ? item.duration_secs : item.durationSecs
      );
      const meta = makeElement(
        "p",
        "search-result-meta",
        duration ? uploader + " · " + duration : uploader
      );
      main.appendChild(meta);
      row.appendChild(main);

      const actions = makeElement("div", "search-result-actions");
      const audioBtn = makeElement(
        "button",
        "btn btn-primary btn-tiny",
        t("search.audioAction")
      );
      audioBtn.type = "button";
      audioBtn.addEventListener("click", () => {
        void handleSearchResultAction("audio", item, audioBtn);
      });
      const videoBtn = makeElement(
        "button",
        "btn btn-glass btn-tiny",
        t("search.videoAction")
      );
      videoBtn.type = "button";
      videoBtn.addEventListener("click", () => {
        void handleSearchResultAction("video", item, videoBtn);
      });
      const grabberBtn = makeElement(
        "button",
        "btn btn-ghost btn-tiny",
        t("search.grabberAction")
      );
      grabberBtn.type = "button";
      grabberBtn.addEventListener("click", () => {
        void handleSearchResultAction("grabber", item, grabberBtn);
      });
      actions.append(audioBtn, videoBtn, grabberBtn);
      row.appendChild(actions);
      els.searchResults.appendChild(row);

      const thumbnailUrl =
        typeof item.thumbnail_url === "string"
          ? item.thumbnail_url
          : typeof item.thumbnailUrl === "string"
            ? item.thumbnailUrl
            : "";
      applyThumbnail(thumb, thumbnailUrl);
    }
  }

  async function handleSearchResultAction(kind, item, button) {
    const url =
      typeof item.webpage_url === "string"
        ? item.webpage_url.trim()
        : typeof item.webpageUrl === "string"
          ? item.webpageUrl.trim()
          : "";
    if (!url) {
      return;
    }
    if (button) {
      button.disabled = true;
    }
    const title = typeof item.title === "string" && item.title.trim() ? item.title.trim() : url;
    try {
      if (kind === "audio") {
        await invoke("enqueue_url", {
          url,
          quality: "audio",
          audioFormat: state.config.audioFormat || "mp3",
          audioQuality: state.config.audioQuality || "best",
          embedMetadata: state.config.embedMetadata !== false,
          embedThumbnail: state.config.embedThumbnail !== false,
        });
        showToast(t("search.addedAudio", { title }), "success");
      } else if (kind === "video") {
        await invoke("enqueue_url", {
          url,
          quality: "best",
          audioFormat: null,
          audioQuality: null,
          embedMetadata: null,
          embedThumbnail: null,
        });
        showToast(t("search.addedVideo", { title }), "success");
      } else if (kind === "grabber") {
        const result = await invoke("capture_urls", {
          text: url,
          quality: null,
          audioFormat: null,
          audioQuality: null,
          embedMetadata: null,
          embedThumbnail: null,
        });
        const packages = Number(result && result.packages) || 0;
        if (packages <= 0) {
          throw new Error(t("search.actionError"));
        }
        showToast(t("search.addedGrabber", { title }), "success");
      }
    } catch (error) {
      showToast(normalizeError(error) || t("search.actionError"), "error");
    } finally {
      if (button) {
        button.disabled = false;
      }
    }
  }

  async function performSearch(rawQuery) {
    const query = String(rawQuery || "").trim();
    if (!query) {
      showToast(t("errors.searchQueryRequired"), "info");
      return;
    }
    const sequence = ++state.searchSeq;
    state.searchOpen = true;
    state.searchQuery = query;
    state.searchLoading = true;
    state.searchError = "";
    state.searchResults = [];
    renderSearchPanel();
    try {
      const results = await invoke("search_media", {
        source: state.searchSource,
        query,
        limit: 10,
      });
      if (sequence !== state.searchSeq) {
        return;
      }
      state.searchLoading = false;
      state.searchResults = Array.isArray(results) ? results : [];
      renderSearchPanel();
    } catch (error) {
      if (sequence !== state.searchSeq) {
        return;
      }
      const raw =
        typeof error === "string"
          ? error
          : error && typeof error.message === "string"
            ? error.message
            : "";
      if (raw.includes("ERR_SEARCH_CANCELLED")) {
        return;
      }
      state.searchLoading = false;
      state.searchError = normalizeError(error) || t("search.error");
      state.searchResults = [];
      renderSearchPanel();
    }
  }

  function handleSearchSourceChange(source) {
    if (source !== "youtube" && source !== "soundcloud") {
      return;
    }
    if (state.searchSource === source) {
      updateSearchSourceButtons();
      return;
    }
    state.searchSource = source;
    updateSearchSourceButtons();
    if (state.searchOpen && state.searchQuery.trim()) {
      void performSearch(state.searchQuery);
    }
  }

  function closeSearchPanel() {
    state.searchOpen = false;
    state.searchSeq += 1;
    state.searchLoading = false;
    state.searchError = "";
    state.searchResults = [];
    state.searchQuery = "";
    clearSearchResultsDom();
    if (els.searchStatus) {
      els.searchStatus.hidden = true;
      setText(els.searchStatus, "");
      els.searchStatus.dataset.state = "";
    }
    if (els.searchPanel) {
      els.searchPanel.hidden = true;
    }
    updateSearchSourceButtons();
  }

  function handleDocumentPointerDown(event) {
    if (!state.searchOpen) {
      return;
    }
    const target = event.target;
    if (!(target instanceof Element)) {
      return;
    }
    if (els.searchPanel && els.searchPanel.contains(target)) {
      return;
    }
    if (els.omnibarForm && els.omnibarForm.contains(target)) {
      return;
    }
    closeSearchPanel();
  }

  function handleOmnibarSubmit(event) {
    if (event) {
      event.preventDefault();
    }
    if (!els.omnibarInput) {
      return;
    }
    const rawValue = els.omnibarInput.value.trim();
    const urls = rawValue
      .split(/\s+/)
      .map((value) => value.trim())
      .filter((value) => value.length > 0);
    if (urls.length === 0) {
      showToast(t("omnibar.emptyToast"), "info");
      els.omnibarInput.focus();
      return;
    }

    if (!/^https?:\/\//i.test(rawValue)) {
      void performSearch(rawValue);
      return;
    }
    if (state.searchOpen) {
      closeSearchPanel();
    }

    const target = state.omnibarTarget === "downloads" ? "downloads" : "grabber";
    els.omnibarInput.value = "";
    showToast(t("omnibar.resolvingToast"), "info");

    void (async () => {
      try {
        if (isConfigDirty()) {
          const saved = await persistConfig(true);
          if (!saved) {
            return;
          }
        }
        if (target === "grabber") {
          const result = await invoke("capture_urls", {
            text: urls.join("\n"),
            quality: null,
            audioFormat: null,
            audioQuality: null,
            embedMetadata: null,
            embedThumbnail: null,
          });
          const packages = Number(result && result.packages) || 0;
          const failed = Number(result && result.failed) || 0;
          if (packages <= 0) {
            showToast(
              failed > 0
                ? t("omnibar.captureFailedSkipped", { failed })
                : t("omnibar.captureFailedNone"),
              "error"
            );
            return;
          }
          showToast(
            (packages === 1
              ? t("omnibar.capturedOne")
              : t("omnibar.capturedMany", { count: packages })) +
              (failed > 0 ? t("omnibar.skippedSuffix", { failed }) : "") +
              ".",
            "success"
          );
        } else if (urls.length > 1) {
          const result = await invoke("enqueue_urls", {
            text: urls.join("\n"),
            quality: null,
            audioFormat: null,
            audioQuality: null,
            embedMetadata: null,
            embedThumbnail: null,
          });
          const added = Number(result && result.added) || 0;
          const failed = Number(result && result.failed) || 0;
          const urlsAdded = Number(result && result.urlsAdded) || 0;
          if (added <= 0) {
            showToast(
              failed > 0
                ? t("omnibar.addFailedSkipped", { failed })
                : t("omnibar.addFailedNone"),
              "error"
            );
            return;
          }
          showToast(
            t(added === 1 ? "omnibar.bulkAddedSingle" : "omnibar.bulkAddedMany", {
              added,
              urls: urlsAdded,
              skipped: failed > 0 ? t("omnibar.skippedSuffix", { failed }) : "",
            }) + ".",
            "success"
          );
        } else {
          const added = await invoke("enqueue_url", {
            url: urls[0],
            quality: null,
            audioFormat: null,
            audioQuality: null,
            embedMetadata: null,
            embedThumbnail: null,
          });
          const count = typeof added === "number" ? added : Number(added) || 0;
          showToast(
            count === 1
              ? t("omnibar.addedSingleOne")
              : t("omnibar.addedSingleMany", { count }),
            "success"
          );
        }
      } catch (error) {
        const message = normalizeError(error);
        showToast(message, "error");
        if (/refresh_token|token|iniciar sesión|sesión/i.test(message)) {
          showView("accounts");
        } else if (/carpeta de destino|configur/i.test(message)) {
          showView("config");
        }
      }
    })();
  }

  function handleGlobalKeydown(event) {
    const player = window.MediaGlassPlayer || null;
    if (event.key === "Escape") {
      if (typeof state.dragCancel === "function") {
        event.preventDefault();
        const cancelDrag = state.dragCancel;
        cancelDrag();
        return;
      }
      if (
        player &&
        typeof player.closePreviewIfOpen === "function" &&
        player.closePreviewIfOpen()
      ) {
        event.preventDefault();
        return;
      }
      if (state.updateModalOpen) {
        event.preventDefault();
        closeUpdateModal();
        return;
      }
      if (els.deleteModal && !els.deleteModal.hidden) {
        event.preventDefault();
        closeDeleteModal();
        return;
      }
      if (isExtractPasswordModalOpen()) {
        event.preventDefault();
        closeExtractPasswordModal();
        return;
      }
      if (isAccountConfigModalOpen()) {
        event.preventDefault();
        closeAccountConfigModal();
        return;
      }
      if (state.searchOpen) {
        event.preventDefault();
        closeSearchPanel();
        return;
      }
      if (isModalOpen()) {
        event.preventDefault();
        closeNewDownloadModal();
        return;
      }
      if (
        player &&
        typeof player.closeAudioIfOpen === "function" &&
        player.closeAudioIfOpen()
      ) {
        event.preventDefault();
        return;
      }
    }
    if (player && typeof player.handleSpace === "function") {
      const blockingLayer =
        (els.deleteModal && !els.deleteModal.hidden) || state.searchOpen || isModalOpen();
      if (!blockingLayer && player.handleSpace(event)) {
        return;
      }
    }
    if (
      (event.ctrlKey || event.metaKey) &&
      !event.altKey &&
      !event.shiftKey &&
      event.key.toLowerCase() === "n"
    ) {
      event.preventDefault();
      openNewDownloadModal();
    }
  }

  function updateModalContext() {
    if (!els.modalDestination) {
      return;
    }
    const folder =
      lastPathSegment(state.config.downloadDir) ||
      lastPathSegment(state.savedDownloadDir) ||
      t("common.noFolder");
    const tokenState = state.config.hasPixivToken
      ? t("common.pixivReady")
      : t("common.pixivNeedsLogin");
    const xState = state.config.hasXSession
      ? t("common.xReady")
      : t("common.xProfilesOnly");
    els.modalDestination.textContent = t("common.destination", {
      folder,
      pixiv: tokenState,
      x: xState,
    });
  }

  function updateNavConfigIndicator() {
    if (els.navConfigDot) {
      els.navConfigDot.hidden = Boolean(state.config.hasPixivToken);
    }
  }

  /* ---------------------------------------------------------------------
     Detección de plataforma y alta de URLs
     --------------------------------------------------------------------- */

  function getInputUrls() {
    return els.urlInput.value
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith("#"));
  }

  function handleUrlInput() {
    state.detectSeq += 1;
    const sequence = state.detectSeq;
    const urls = getInputUrls();
    const url = urls[0] || "";
    if (els.urlLinesHint) {
      setText(
        els.urlLinesHint,
        urls.length > 1 ? t("common.linkCount", { count: urls.length }) : ""
      );
    }

    if (state.detectTimer) {
      window.clearTimeout(state.detectTimer);
      state.detectTimer = null;
    }

    if (!url) {
      setPlatformBadge(null, "empty");
      updateAddButton();
      return;
    }

    setPlatformBadge(null, "pending");
    updateAddButton();

    state.detectTimer = window.setTimeout(async () => {
      try {
        const platform = await invoke("detect_platform", { url });
        if (sequence !== state.detectSeq) {
          return;
        }
        const name = typeof platform === "string" && platform.trim() ? platform.trim() : null;
        setPlatformBadge(name, name ? "detected" : "unsupported");
      } catch (_error) {
        if (sequence !== state.detectSeq) {
          return;
        }
        setPlatformBadge(null, "unsupported");
      }
      updateAddButton();
    }, DETECT_DELAY_MS);
  }

  async function handleImportUrlsFile() {
    const file =
      els.urlsFileInput && els.urlsFileInput.files ? els.urlsFileInput.files[0] : null;
    if (!file) {
      return;
    }
    try {
      const text = (await file.text()).trim();
      if (!text) {
        showToast(t("toast.importEmpty"), "info");
        return;
      }
      const current = els.urlInput.value.trim();
      els.urlInput.value = current ? current + "\n" + text : text;
      handleUrlInput();
      showToast(t("toast.importDone", { file: file.name || "archivo.txt" }), "success");
    } catch (_error) {
      showToast(t("toast.importError"), "error");
    } finally {
      if (els.urlsFileInput) {
        els.urlsFileInput.value = "";
      }
    }
  }

  function platformClassKey(value) {
    const normalized = String(value || "").trim().toLowerCase();
    if (normalized === "youtube music") {
      return "youtube";
    }
    return normalized.replace(/[^a-z0-9]+/g, "-");
  }

  function updateAudioOptionsRow() {
    const isYtdlp = Boolean(
      state.detectedPlatform && YTDLP_PLATFORMS.includes(state.detectedPlatform)
    );
    const isAudio = Boolean(
      isYtdlp && els.youtubeQuality && els.youtubeQuality.value === "audio"
    );
    if (els.audioOptionsRow) {
      els.audioOptionsRow.hidden = !isAudio;
    }
  }

  function selectedAudioOptions() {
    return {
      audioFormat: els.youtubeAudioFormat
        ? els.youtubeAudioFormat.value
        : state.config.audioFormat || "mp3",
      audioQuality: els.youtubeAudioQuality
        ? els.youtubeAudioQuality.value
        : state.config.audioQuality || "best",
      embedMetadata: els.youtubeEmbedMetadata
        ? Boolean(els.youtubeEmbedMetadata.checked)
        : state.config.embedMetadata !== false,
      embedThumbnail: els.youtubeEmbedThumbnail
        ? Boolean(els.youtubeEmbedThumbnail.checked)
        : state.config.embedThumbnail !== false,
    };
  }

  function setPlatformBadge(platform, mode) {
    els.platformBadge.classList.remove(
      "is-empty",
      "is-pending",
      "is-detected",
      "is-unsupported",
      "is-x",
      "is-pixiv",
      "is-youtube",
      "is-direct"
    );
    for (const ytdlpPlatform of YTDLP_PLATFORMS) {
      els.platformBadge.classList.remove("is-" + platformClassKey(ytdlpPlatform));
    }
    for (const hosterClass of ["is-mediafire", "is-pixeldrain", "is-gofile", "is-gdrive", "is-dropbox"]) {
      els.platformBadge.classList.remove(hosterClass);
    }
    els.platformBadge.classList.add(`is-${mode}`);

    const detectedName = mode === "detected" && platform ? platform : null;
    if (mode !== "pending" && state.lastDetectedPlatform !== detectedName) {
      state.lastDetectedPlatform = detectedName;
      state.qualityUserOverride = false;
    }
    state.detectedPlatform = detectedName;
    const isYtDlpPlatform = Boolean(detectedName && YTDLP_PLATFORMS.includes(detectedName));
    if (els.youtubeQualityRow) {
      els.youtubeQualityRow.hidden = !isYtDlpPlatform;
    }

    if (detectedName) {
      els.platformBadge.textContent =
        detectedName === "Directo" ? t("common.directPlatform") : detectedName;
      if (detectedName === "X") {
        els.platformBadge.classList.add("is-x");
      } else if (detectedName === "Pixiv") {
        els.platformBadge.classList.add("is-pixiv");
      } else if (detectedName === "Directo") {
        els.platformBadge.classList.add("is-direct");
      } else if (isYtDlpPlatform) {
        els.platformBadge.classList.add("is-" + platformClassKey(detectedName));
        if (els.youtubeQuality) {
          if (AUTO_AUDIO_PLATFORMS.includes(detectedName) && !state.qualityUserOverride) {
            els.youtubeQuality.value = "audio";
          } else if (!state.qualityUserOverride) {
            els.youtubeQuality.value = state.config.defaultYoutubeQuality || "best";
          }
        }
      } else {
        const hosterClass = HOSTER_CLASS_MAP[detectedName.toLowerCase()];
        if (hosterClass) {
          els.platformBadge.classList.add("is-" + hosterClass);
        }
      }
    } else if (mode === "pending") {
      els.platformBadge.textContent = t("downloads.platformPending");
    } else if (mode === "unsupported") {
      els.platformBadge.textContent = t("common.unsupported");
    } else {
      els.platformBadge.textContent = t("downloads.platformEmpty");
    }

    updateAudioOptionsRow();
    const unsupported = mode === "unsupported";
    els.urlInput.classList.toggle("is-invalid", unsupported);
    els.urlInput.setAttribute("aria-invalid", unsupported ? "true" : "false");
  }

  function updateAddButton() {
    const urls = getInputUrls();
    const hasUrl = urls.length > 0;
    els.addBtn.disabled = state.adding || !hasUrl;
    els.addBtn.classList.toggle("is-busy", state.adding);
    if (els.sendToGrabberBtn) {
      els.sendToGrabberBtn.disabled = state.adding || !hasUrl;
    }
    els.addLabel.textContent = state.adding
      ? t("downloads.addButtonResolving")
      : urls.length > 1
        ? t("downloads.addButtonBatch", { count: urls.length })
        : t("downloads.addButton");
  }

  function setAdding(adding) {
    state.adding = adding;
    updateAddButton();
    updateConfigControls();
  }

  function resetDownloadModalComposer() {
    els.urlInput.value = "";
    if (els.urlsFileInput) {
      els.urlsFileInput.value = "";
    }
    state.detectSeq += 1;
    if (state.detectTimer) {
      window.clearTimeout(state.detectTimer);
      state.detectTimer = null;
    }
    if (els.urlLinesHint) {
      setText(els.urlLinesHint, "");
    }
    state.qualityUserOverride = false;
    state.lastDetectedPlatform = null;
    setPlatformBadge(null, "empty");
  }

  async function handleAddSubmit(event) {
    event.preventDefault();
    if (state.adding) {
      return;
    }

    const rawText = els.urlInput.value;
    const urls = getInputUrls();
    if (urls.length === 0) {
      showToast(t("toast.addAtLeastOne"), "info");
      els.urlInput.focus();
      return;
    }

    const quality =
      YTDLP_PLATFORMS.includes(state.detectedPlatform) && els.youtubeQuality
        ? els.youtubeQuality.value
        : null;
    const audioOptions = selectedAudioOptions();

    // El modal se cierra de inmediato: la resolución ocurre en segundo plano.
    resetDownloadModalComposer();
    closeNewDownloadModal();
    setAdding(false);
    showToast(t("toast.omnibarResolving"), "info");

    void (async () => {
      try {
        if (isConfigDirty()) {
          const saved = await persistConfig(true);
          if (!saved) {
            return;
          }
        }

        let message = "";
        if (urls.length > 1) {
          const result = await invoke("enqueue_urls", {
            text: rawText,
            quality,
            ...audioOptions,
          });
          const added = Number(result && result.added) || 0;
          const failed = Number(result && result.failed) || 0;
          const urlsAdded = Number(result && result.urlsAdded) || 0;
          if (added <= 0) {
            showToast(
              failed > 0
                ? t("toast.addFailedSkipped", { failed })
                : t("toast.addFailedNone"),
              "error"
            );
            return;
          }
          const skipped =
            failed > 0 ? t("toast.skippedSuffix", { failed }) : "";
          message =
            added === 1
              ? t("omnibar.bulkAddedSingle", { urls: urlsAdded, skipped }) + "."
              : t("omnibar.bulkAddedMany", { added, urls: urlsAdded, skipped }) + ".";
        } else {
          const added = await invoke("enqueue_url", {
            url: urls[0],
            quality,
            ...audioOptions,
          });
          const count = typeof added === "number" ? added : Number(added) || 0;
          message =
            count === 1
              ? t("toast.addedOne")
              : t("toast.addedMany", { count });
        }
        showToast(message, "success");
      } catch (error) {
        const message = normalizeError(error);
        showToast(message, "error");
        if (/refresh_token|token|iniciar sesión|sesión/i.test(message)) {
          showView("accounts");
        } else if (/carpeta de destino|configur/i.test(message)) {
          showView("config");
        }
      }
    })();
  }

  /* ---------------------------------------------------------------------
     Issue #28: ordenamiento, prioridades, lotes, drag & drop y límites
     --------------------------------------------------------------------- */

  function readStoredDownloadsSortKey() {
    try {
      const raw = window.localStorage.getItem(DOWNLOADS_SORT_KEY);
      return raw && DOWNLOADS_SORT_OPTIONS.includes(raw) ? raw : "manual";
    } catch (_error) {
      return "manual";
    }
  }

  function readStoredDownloadsSortDirection() {
    try {
      const raw = window.localStorage.getItem(DOWNLOADS_SORT_DIRECTION_KEY);
      return raw === "desc" ? "desc" : "asc";
    } catch (_error) {
      return "asc";
    }
  }

  function persistDownloadsSort() {
    try {
      window.localStorage.setItem(DOWNLOADS_SORT_KEY, state.downloadsSortKey);
      window.localStorage.setItem(DOWNLOADS_SORT_DIRECTION_KEY, state.downloadsSortDirection);
    } catch (_error) {
      // localStorage puede no estar disponible; el orden sigue activo en memoria.
    }
  }

  function syncDownloadsSortControls() {
    if (els.downloadsSortSelect) {
      els.downloadsSortSelect.value = state.downloadsSortKey;
    }
    if (els.downloadsSortDirection) {
      els.downloadsSortDirection.dataset.direction = state.downloadsSortDirection;
      els.downloadsSortDirection.setAttribute(
        "aria-label",
        t("downloads.sortDirectionAria", {
          direction: state.downloadsSortDirection === "desc" ? "Desc" : "Asc",
        })
      );
    }
    if (els.downloadsSortDirectionLabel) {
      els.downloadsSortDirectionLabel.textContent =
        state.downloadsSortDirection === "desc"
          ? t("downloads.sortDirectionDesc")
          : t("downloads.sortDirectionAsc");
    }
  }

  function readStoredDownloadsTypeFilter() {
    try {
      const raw = window.localStorage.getItem(DOWNLOADS_TYPE_FILTER_KEY);
      return raw && DOWNLOADS_TYPE_FILTERS.includes(raw) ? raw : "all";
    } catch (_error) {
      return "all";
    }
  }

  function persistDownloadsTypeFilter(filter) {
    try {
      window.localStorage.setItem(DOWNLOADS_TYPE_FILTER_KEY, filter);
    } catch (_error) {
      // localStorage puede no estar disponible; el filtro sigue activo en memoria.
    }
  }

  function syncDownloadsTypeFilterControl() {
    if (els.downloadsTypeFilter && els.downloadsTypeFilter.value !== state.downloadsTypeFilter) {
      els.downloadsTypeFilter.value = state.downloadsTypeFilter;
    }
  }

  function handleDownloadsTypeFilterChange() {
    const raw = els.downloadsTypeFilter ? els.downloadsTypeFilter.value : "all";
    state.downloadsTypeFilter = DOWNLOADS_TYPE_FILTERS.includes(raw) ? raw : "all";
    state.downloadsPage = 0;
    persistDownloadsTypeFilter(state.downloadsTypeFilter);
    syncDownloadsTypeFilterControl();
    applyVisibility();
  }

  function handleDownloadsSortKeyChange() {
    const raw = els.downloadsSortSelect ? els.downloadsSortSelect.value : "manual";
    state.downloadsSortKey = DOWNLOADS_SORT_OPTIONS.includes(raw) ? raw : "manual";
    state.downloadsPage = 0;
    persistDownloadsSort();
    syncDownloadsSortControls();
    applyVisibility();
    updateDragHandleState();
  }

  function handleDownloadsSortDirectionToggle() {
    state.downloadsSortDirection = state.downloadsSortDirection === "desc" ? "asc" : "desc";
    state.downloadsPage = 0;
    persistDownloadsSort();
    syncDownloadsSortControls();
    applyVisibility();
    updateDragHandleState();
  }

  function normalizeTaskPriority(value) {
    const normalized = String(value || "").toLowerCase();
    return TASK_PRIORITIES.includes(normalized) ? normalized : "normal";
  }

  function taskPriority(task) {
    return normalizeTaskPriority(task ? task.priority : "normal");
  }

  function taskPriorityLabel(task) {
    const priority = taskPriority(task);
    if (priority === "high") {
      return t("downloads.priorityHigh");
    }
    if (priority === "low") {
      return t("downloads.priorityLow");
    }
    return t("downloads.priorityNormal");
  }

  function taskQueueOrderValue(task) {
    const value = Number(task && task.queue_order);
    return Number.isFinite(value) ? value : 0;
  }

  function priorityRank(priority) {
    const normalized = normalizeTaskPriority(priority);
    return normalized === "high" ? 2 : normalized === "low" ? 0 : 1;
  }

  function taskStatusRank(task) {
    const key = statusInfo(task.status).key;
    const ranks = { downloading: 0, queued: 1, paused: 2, failed: 3, completed: 4 };
    return hasOwn(ranks, key) ? ranks[key] : 5;
  }

  function classifyTaskMediaType(task) {
    if (!task) {
      return "other";
    }
    if (task.audio_only === true) {
      return "audio";
    }
    const value =
      taskOpenablePath(task) ||
      (typeof task.file_name === "string" && task.file_name) ||
      (typeof task.dest_path === "string" && task.dest_path) ||
      "";
    const match = /\.([a-z0-9]+)$/i.exec(String(value).trim());
    const extension = match ? match[1].toLowerCase() : "";
    if (AUDIO_MEDIA_EXTENSIONS.has(extension)) {
      return "audio";
    }
    if (VIDEO_MEDIA_EXTENSIONS.has(extension)) {
      return "video";
    }
    if (IMAGE_MEDIA_EXTENSIONS.has(extension)) {
      return "image";
    }
    return "other";
  }

  function taskMediaTypeKey(task) {
    return classifyTaskMediaType(task);
  }

  function taskSortText(task) {
    const title = typeof task.title === "string" && task.title.trim() ? task.title.trim() : "";
    const fileName = typeof task.file_name === "string" ? task.file_name.trim() : "";
    return normalizeSearchText(title || fileName || task.id || "");
  }

  function compareTasksBySort(left, right, key) {
    if (key === "name") {
      return taskSortText(left).localeCompare(taskSortText(right));
    }
    if (key === "platform") {
      const leftPlatform = normalizeSearchText(left.provider || "");
      const rightPlatform = normalizeSearchText(right.provider || "");
      return leftPlatform.localeCompare(rightPlatform);
    }
    if (key === "media_type") {
      return taskMediaTypeKey(left).localeCompare(taskMediaTypeKey(right));
    }
    if (key === "size") {
      const leftSize =
        Number(left.total_bytes) > 0 ? Number(left.total_bytes) : Number(left.downloaded_bytes) || 0;
      const rightSize =
        Number(right.total_bytes) > 0 ? Number(right.total_bytes) : Number(right.downloaded_bytes) || 0;
      return leftSize - rightSize;
    }
    if (key === "status") {
      return taskStatusRank(left) - taskStatusRank(right);
    }
    if (key === "created_at") {
      return (Number(left.created_at) || 0) - (Number(right.created_at) || 0);
    }
    if (key === "manual") {
      // Espeja el orden real de claim_next: prioridad (alta -> normal -> baja)
      // y, a igual prioridad, queue_order ascendente.
      const priorityDiff =
        priorityRank(taskPriority(right)) - priorityRank(taskPriority(left));
      if (priorityDiff !== 0) {
        return priorityDiff;
      }
      const manualOrderDiff = taskQueueOrderValue(left) - taskQueueOrderValue(right);
      if (manualOrderDiff !== 0) {
        return manualOrderDiff;
      }
      return String(left.id || "").localeCompare(String(right.id || ""));
    }
    const orderDiff = taskQueueOrderValue(left) - taskQueueOrderValue(right);
    if (orderDiff !== 0) {
      return orderDiff;
    }
    return String(left.id || "").localeCompare(String(right.id || ""));
  }

  function sortedTaskEntries() {
    const entries = filteredTaskEntries();
    const key = state.downloadsSortKey;
    const direction = state.downloadsSortDirection === "desc" ? -1 : 1;
    return entries.sort((left, right) => {
      const primary = compareTasksBySort(left.task, right.task, key);
      if (primary !== 0) {
        return primary * direction;
      }
      // Desempate estable por orden manual/id para que el DOM no baile.
      const manual = compareTasksBySort(left.task, right.task, "manual");
      if (manual !== 0) {
        return manual;
      }
      return String(left.task.id).localeCompare(String(right.task.id));
    });
  }

  function manualTaskIds(descending) {
    const indexed = state.tasks.map((task, index) => ({ task, index }));
    indexed.sort((left, right) => {
      const diff = compareTasksBySort(left.task, right.task, "manual");
      if (diff !== 0) {
        return diff;
      }
      return left.index - right.index;
    });
    const ids = indexed.map((entry) => entry.task.id);
    return descending ? ids.reverse() : ids;
  }

  function clearDropIndicators() {
    for (const refs of state.groupElements.values()) {
      if (refs.root) {
        refs.root.classList.remove("is-drop-before", "is-drop-after");
      }
    }
    for (const refs of state.taskElements.values()) {
      if (refs.root) {
        refs.root.classList.remove("is-drop-before", "is-drop-after");
      }
    }
  }

  function applyDragHandleState(handle) {
    if (!handle) {
      return;
    }
    const manual = state.downloadsSortKey === "manual";
    const title = manual
      ? t("downloads.dragHandleTitle")
      : t("downloads.dragHandleDisabledTitle");
    handle.classList.toggle("is-disabled", !manual);
    handle.setAttribute("aria-disabled", manual ? "false" : "true");
    handle.tabIndex = manual ? 0 : -1;
    handle.setAttribute("title", title);
    handle.setAttribute("aria-label", title);
  }

  function updateDragHandleState() {
    for (const refs of state.groupElements.values()) {
      applyDragHandleState(refs.dragHandle);
    }
    for (const refs of state.taskElements.values()) {
      applyDragHandleState(refs.dragHandle);
    }
  }

  function setupDragAndDrop(root, handle, dragPayload, targetPayload) {
    if (!root || !handle) {
      return;
    }
    const DRAG_THRESHOLD_PX = 4;
    const AUTO_SCROLL_EDGE_PX = 56;
    const BODY_DRAGGING_CLASS = "is-reorder-dragging";
    let pointerId = null;
    let startX = 0;
    let startY = 0;
    let dragging = false;
    let activeTarget = null;
    let dropAfter = false;
    let ghostEl = null;
    let ghostFrame = null;
    let ghostX = 0;
    let ghostY = 0;
    let lastPointerX = 0;
    let lastPointerY = 0;

    const manualActive = () => state.downloadsSortKey === "manual";

    const targetInfoForRoot = (targetRoot) => {
      if (!targetRoot) {
        return null;
      }
      if (targetRoot === root) {
        return targetPayload();
      }
      if (state.dragState && state.dragState.kind === "group") {
        const groupId = targetRoot.dataset ? targetRoot.dataset.groupId : "";
        return groupId ? { kind: "group", id: groupId } : null;
      }
      const taskId = targetRoot.dataset ? targetRoot.dataset.taskId : "";
      return taskId ? { kind: "task", id: taskId } : null;
    };

    const clearActiveTarget = () => {
      if (activeTarget) {
        activeTarget.classList.remove("is-drop-before", "is-drop-after");
        activeTarget = null;
      }
      dropAfter = false;
    };

    const resolveDropTarget = (clientX, clientY) => {
      if (!state.dragState) {
        return null;
      }
      const element = document.elementFromPoint(clientX, clientY);
      if (!element || typeof element.closest !== "function") {
        return null;
      }
      if (state.dragState.kind === "group") {
        const candidate = element.closest(".group-card");
        if (
          !candidate ||
          candidate === root ||
          !els.groupList.contains(candidate) ||
          !candidate.dataset.groupId
        ) {
          return null;
        }
        return candidate;
      }
      if (state.dragState.kind === "task") {
        const candidate = element.closest(".task-item");
        if (!candidate || candidate === root || !candidate.dataset.taskId) {
          return null;
        }
        return candidate;
      }
      return null;
    };

    const updateDropTarget = (clientX, clientY) => {
      if (!dragging || !state.dragState) {
        return;
      }
      const candidate = resolveDropTarget(clientX, clientY);
      if (!candidate) {
        clearActiveTarget();
        return;
      }
      if (candidate !== activeTarget) {
        clearActiveTarget();
        activeTarget = candidate;
      }
      const rect = candidate.getBoundingClientRect();
      dropAfter = clientY > rect.top + rect.height / 2;
      candidate.classList.toggle("is-drop-before", !dropAfter);
      candidate.classList.toggle("is-drop-after", dropAfter);
    };

    const createDragGhost = (kind) => {
      const ghost = makeElement("div", "drag-ghost drag-ghost-" + kind);
      ghost.setAttribute("aria-hidden", "true");
      const mark = makeElement("span", "drag-ghost-mark", "⋮⋮");
      const copy = makeElement("span", "drag-ghost-copy");
      const titleSource = root.querySelector(
        kind === "group" ? ".group-title" : ".task-title"
      );
      const titleText =
        (titleSource && titleSource.textContent ? titleSource.textContent.trim() : "") ||
        (root.dataset
          ? kind === "group"
            ? root.dataset.groupId || ""
            : root.dataset.taskId || ""
          : "") ||
        t("downloads.dragHandleTitle");
      copy.appendChild(makeElement("span", "drag-ghost-title", titleText));
      const badgeSource =
        kind === "group"
          ? root.querySelector(".provider-badge")
          : root.querySelector(".task-meta");
      const badgeText =
        badgeSource && badgeSource.textContent ? badgeSource.textContent.trim() : "";
      if (badgeText) {
        copy.appendChild(makeElement("span", "drag-ghost-badge", badgeText));
      }
      ghost.append(mark, copy);
      document.body.appendChild(ghost);
      return ghost;
    };

    const applyGhostTransform = () => {
      if (ghostEl) {
        ghostEl.style.transform =
          "translate3d(" + Math.round(ghostX) + "px, " + Math.round(ghostY) + "px, 0)";
      }
    };

    const stopGhostFrame = () => {
      if (ghostFrame !== null) {
        window.cancelAnimationFrame(ghostFrame);
        ghostFrame = null;
      }
    };

    const removeDragGhost = () => {
      stopGhostFrame();
      if (ghostEl) {
        ghostEl.remove();
        ghostEl = null;
      }
    };

    const dragFrame = () => {
      ghostFrame = null;
      if (!dragging) {
        return;
      }
      applyGhostTransform();
      const scroller = els.mainBody;
      if (scroller) {
        const rect = scroller.getBoundingClientRect();
        const topEdge = rect.top + AUTO_SCROLL_EDGE_PX;
        const bottomEdge = rect.bottom - AUTO_SCROLL_EDGE_PX;
        let delta = 0;
        if (lastPointerY < topEdge) {
          const strength = Math.min(1, (topEdge - lastPointerY) / AUTO_SCROLL_EDGE_PX);
          delta = -Math.max(4, Math.round(strength * 22));
        } else if (lastPointerY > bottomEdge) {
          const strength = Math.min(1, (lastPointerY - bottomEdge) / AUTO_SCROLL_EDGE_PX);
          delta = Math.max(4, Math.round(strength * 22));
        }
        if (delta !== 0) {
          const previousScroll = scroller.scrollTop;
          scroller.scrollTop = previousScroll + delta;
          if (scroller.scrollTop !== previousScroll) {
            updateDropTarget(lastPointerX, lastPointerY);
          }
        }
      }
      if (dragging) {
        ghostFrame = window.requestAnimationFrame(dragFrame);
      }
    };

    const scheduleGhostFrame = () => {
      if (dragging && ghostFrame === null) {
        ghostFrame = window.requestAnimationFrame(dragFrame);
      }
    };

    const releasePointerCaptureSafe = (id) => {
      if (id === null || id === undefined) {
        return;
      }
      try {
        if (
          typeof handle.hasPointerCapture === "function" &&
          handle.hasPointerCapture(id)
        ) {
          handle.releasePointerCapture(id);
        }
      } catch (_error) {
        // El puntero ya no está activo; no hay captura que liberar.
      }
    };

    const removeWindowListeners = () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerCancel);
    };

    const cleanup = () => {
      const id = pointerId;
      pointerId = null;
      dragging = false;
      startX = 0;
      startY = 0;
      removeWindowListeners();
      if (state.dragState && state.dragState.sourceRoot === root) {
        state.dragState = null;
      }
      if (state.dragCancel === cancelDrag) {
        state.dragCancel = null;
      }
      clearActiveTarget();
      root.classList.remove("is-dragging");
      clearDropIndicators();
      document.body.classList.remove(BODY_DRAGGING_CLASS);
      removeDragGhost();
      releasePointerCaptureSafe(id);
    };

    const cancelDrag = () => {
      cleanup();
    };

    function onPointerMove(event) {
      if (pointerId === null || event.pointerId !== pointerId) {
        return;
      }
      if (!manualActive()) {
        cancelDrag();
        return;
      }
      if (event.cancelable) {
        event.preventDefault();
      }
      if (!dragging) {
        const dx = event.clientX - startX;
        const dy = event.clientY - startY;
        if (dx * dx + dy * dy < DRAG_THRESHOLD_PX * DRAG_THRESHOLD_PX) {
          return;
        }
        const payload = dragPayload();
        if (!payload) {
          cancelDrag();
          return;
        }
        dragging = true;
        state.dragState = {
          kind: payload.kind,
          id: payload.id,
          sourceRoot: root,
        };
        root.classList.add("is-dragging");
        document.body.classList.add(BODY_DRAGGING_CLASS);
        ghostEl = createDragGhost(payload.kind);
        ghostX = event.clientX + 14;
        ghostY = event.clientY + 14;
        applyGhostTransform();
        scheduleGhostFrame();
      }
      lastPointerX = event.clientX;
      lastPointerY = event.clientY;
      ghostX = event.clientX + 14;
      ghostY = event.clientY + 14;
      scheduleGhostFrame();
      updateDropTarget(event.clientX, event.clientY);
    }

    function onPointerUp(event) {
      if (pointerId === null || event.pointerId !== pointerId) {
        return;
      }
      if (event.cancelable) {
        event.preventDefault();
      }
      if (dragging && manualActive()) {
        updateDropTarget(event.clientX, event.clientY);
        const dragInfo = state.dragState
          ? { kind: state.dragState.kind, id: state.dragState.id }
          : null;
        const targetInfo = targetInfoForRoot(activeTarget);
        const after = dropAfter;
        const shouldCommit = Boolean(
          dragInfo && targetInfo && activeTarget && activeTarget !== root
        );
        cleanup();
        if (shouldCommit) {
          void performReorderDrop(dragInfo, targetInfo, after);
        }
        return;
      }
      cleanup();
    }

    function onPointerCancel(event) {
      if (pointerId === null || event.pointerId !== pointerId) {
        return;
      }
      cancelDrag();
    }

    handle.addEventListener("pointerdown", (event) => {
      if (!manualActive() || handle.classList.contains("is-disabled")) {
        return;
      }
      if (event.pointerType === "mouse" && event.button !== 0) {
        return;
      }
      if (pointerId !== null) {
        return;
      }
      if (event.cancelable) {
        event.preventDefault();
      }
      event.stopPropagation();
      if (typeof state.dragCancel === "function") {
        state.dragCancel();
      }
      pointerId = event.pointerId;
      startX = event.clientX;
      startY = event.clientY;
      dragging = false;
      activeTarget = null;
      dropAfter = false;
      state.dragCancel = cancelDrag;
      try {
        handle.setPointerCapture(pointerId);
      } catch (_error) {
        // En eventos sintéticos o navegadores sin captura, los listeners de
        // window mantienen el arrastre activo hasta pointerup/pointercancel.
      }
      window.addEventListener("pointermove", onPointerMove, { passive: false });
      window.addEventListener("pointerup", onPointerUp);
      window.addEventListener("pointercancel", onPointerCancel);
    });
  }

  function applyQueueTaskPatch(task, patch) {
    if (!task || !patch || typeof patch !== "object") {
      return;
    }
    if (hasOwn(patch, "priority")) {
      task.priority = normalizeTaskPriority(patch.priority);
    }
    if (hasOwn(patch, "queue_order")) {
      const order = Number(patch.queue_order);
      if (Number.isFinite(order)) {
        task.queue_order = order;
      }
    }
    if (hasOwn(patch, "status")) {
      task.status = patch.status;
    }
    if (hasOwn(patch, "error")) {
      task.error = typeof patch.error === "string" ? patch.error : null;
    }
  }

  function refreshQueueViewAfterDelta() {
    if (state.uiSuspended) {
      state.queueSyncPending = true;
      scheduleVisualFlush();
      return;
    }
    applyVisibility();
    updateQueueSummary();
    updateFilterCounts();
    updateControls();
    updateDashboard();
    updateDashboardRecent();
    refreshLibraryIfChanged();
  }

  function applyQueueMutationResponse(response, refresh = true) {
    if (Array.isArray(response)) {
      // Compatibilidad con respuestas antiguas: snapshot completo de tareas.
      state.tasks = response.filter(isTaskLike);
      rebuildGroups();
      if (refresh) {
        syncQueueView();
      }
      return true;
    }
    if (!response || typeof response !== "object") {
      return false;
    }
    const updatedTasks = Array.isArray(response.updatedTasks)
      ? response.updatedTasks
      : Array.isArray(response.updated_tasks)
        ? response.updated_tasks
        : [];
    const patches = Array.isArray(response.patches) ? response.patches : [];
    if (updatedTasks.length === 0 && patches.length === 0) {
      return true;
    }
    let needsResync = false;
    for (const raw of updatedTasks) {
      if (!isTaskLike(raw)) {
        continue;
      }
      const existing = state.taskIndex.get(raw.id);
      if (!existing) {
        needsResync = true;
        continue;
      }
      const wasLibraryCompleted = isCompletedLibraryTask(existing);
      Object.assign(existing, raw);
      if (isCompletedLibraryTask(existing) !== wasLibraryCompleted) {
        handleLibraryCompletionChanged();
      }
      state.taskStatusKeys.set(existing.id, statusInfo(existing.status).key);
      if (statusInfo(existing.status).key !== "downloading") {
        state.taskSpeeds.delete(existing.id);
      }
    }
    for (const patch of patches) {
      if (!patch || typeof patch !== "object" || typeof patch.id !== "string") {
        continue;
      }
      const existing = state.taskIndex.get(patch.id);
      if (!existing) {
        needsResync = true;
        continue;
      }
      const wasLibraryCompleted = isCompletedLibraryTask(existing);
      applyQueueTaskPatch(existing, patch);
      if (isCompletedLibraryTask(existing) !== wasLibraryCompleted) {
        handleLibraryCompletionChanged();
      }
      state.taskStatusKeys.set(existing.id, statusInfo(existing.status).key);
      if (statusInfo(existing.status).key !== "downloading") {
        state.taskSpeeds.delete(existing.id);
      }
    }
    if (needsResync) {
      void resyncRuntimeState();
      return false;
    }
    if (refresh) {
      refreshQueueViewAfterDelta();
    }
    return true;
  }

  async function performReorderDrop(dragInfo, targetInfo, after) {
    if (state.downloadsSortKey !== "manual") {
      return;
    }
    const taskById = (id) =>
      state.tasks.find((task) => task.id === id) || state.taskIndex.get(id) || null;
    const idsFor = (info, orderIds) => {
      if (info.kind === "group") {
        return orderIds.filter((id) => {
          const task = taskById(id);
          return task && taskGroupId(task) === info.id;
        });
      }
      return orderIds.includes(info.id) && taskById(info.id) ? [info.id] : [];
    };

    let fullIds = manualTaskIds(false);
    let dragIds = idsFor(dragInfo, fullIds);
    let targetIds = idsFor(targetInfo, fullIds);
    if (dragIds.length === 0 || targetIds.length === 0) {
      return;
    }
    if (targetIds.some((id) => dragIds.includes(id))) {
      return;
    }

    const targetTask = taskById(targetIds[0]);
    if (!targetTask) {
      return;
    }
    const targetPriority = taskPriority(targetTask);
    const movedTasks = dragIds.map((id) => taskById(id)).filter(Boolean);
    const prioritySyncNeeded = movedTasks.some(
      (task) => taskPriority(task) !== targetPriority
    );

    try {
      if (prioritySyncNeeded) {
        // El orden manual agrupa por prioridad: sincronizamos la prioridad del
        // elemento movido con la del destino para que caiga donde se soltó.
        const priorityResult =
          dragInfo.kind === "group"
            ? await invoke("set_batch_priority", {
                groupId: dragInfo.id,
                priority: targetPriority,
              })
            : await invoke("set_task_priority", {
                ids: [dragInfo.id],
                priority: targetPriority,
              });
        if (Array.isArray(priorityResult) || (priorityResult && typeof priorityResult === "object")) {
          applyQueueMutationResponse(priorityResult, false);
        } else {
          for (const id of dragIds) {
            const task = state.taskIndex.get(id);
            if (task) {
              task.priority = targetPriority;
            }
          }
        }
        fullIds = manualTaskIds(false);
        dragIds = idsFor(dragInfo, fullIds);
        targetIds = idsFor(targetInfo, fullIds);
        if (dragIds.length === 0 || targetIds.length === 0) {
          return;
        }
        if (targetIds.some((id) => dragIds.includes(id))) {
          return;
        }
      }

      const backendAfter =
        state.downloadsSortDirection === "desc" ? !Boolean(after) : Boolean(after);
      const result = await invoke("move_queue_item", {
        sourceKind: dragInfo.kind,
        sourceId: dragInfo.id,
        targetKind: targetInfo.kind,
        targetId: targetInfo.id,
        after: backendAfter,
      });
      applyQueueMutationResponse(result);
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    }
  }

  async function handleMoveToTop(target) {
    const payload = {
      ids: target && Array.isArray(target.ids) ? target.ids : null,
      groupId: target && target.groupId ? target.groupId : null,
    };
    if (!payload.ids && !payload.groupId) {
      return;
    }
    try {
      const result = await invoke("move_to_top", payload);
      if (applyQueueMutationResponse(result)) {
        showToast(t("toast.movedToTop"), "success");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    }
  }

  async function handleSetTaskPriority(taskId, priority) {
    const normalized = normalizeTaskPriority(priority);
    try {
      const result = await invoke("set_task_priority", {
        ids: [taskId],
        priority: normalized,
      });
      if (applyQueueMutationResponse(result)) {
        showToast(t("toast.priorityUpdated"), "success");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    }
  }

  async function handleSetBatchPriority(groupId, priority) {
    const normalized = normalizeTaskPriority(priority);
    try {
      const result = await invoke("set_batch_priority", {
        groupId,
        priority: normalized,
      });
      if (applyQueueMutationResponse(result)) {
        showToast(t("toast.priorityUpdated"), "success");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    }
  }

  async function handleBatchAction(groupId, action) {
    if (!groupId || state.groupActionBusy.has(groupId)) {
      return;
    }
    const command =
      action === "pause"
        ? "pause_batch"
        : action === "resume"
          ? "resume_batch"
          : action === "cancel"
            ? "cancel_batch"
            : "";
    if (!command) {
      return;
    }
    state.groupActionBusy.add(groupId);
    try {
      const result = await invoke(command, { groupId });
      if (action === "resume") {
        state.control = "running";
      }
      applyQueueMutationResponse(result);
      showToast(
        action === "pause"
          ? t("toast.batchPaused")
          : action === "resume"
            ? t("toast.batchResumed")
            : t("toast.batchStopped"),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.groupActionBusy.delete(groupId);
      if (state.groupIndex.has(groupId)) {
        updateGroupCard(groupId);
      }
    }
  }

  function formatSpeedLimitForUnit(kbps, unit) {
    const value = Number(kbps) || 0;
    if (value <= 0) {
      return "0";
    }
    if (unit === "MB") {
      const megabytes = value / 1024;
      return String(Math.round(megabytes * 1000) / 1000);
    }
    return String(Math.round(value));
  }

  function readSpeedInputKbps(unit) {
    const raw = Number.parseFloat(els.statusSpeedValue ? els.statusSpeedValue.value : "0");
    if (!Number.isFinite(raw) || raw < 0) {
      return NaN;
    }
    const kbps = unit === "MB" ? Math.round(raw * 1024) : Math.round(raw);
    return kbps;
  }

  function syncRuntimeLimitControls() {
    if (!els.statusMaxConcurrent) {
      return;
    }
    const config = state.config;
    els.statusMaxConcurrent.value = String(config.maxConcurrentDownloads || 2);
    if (els.statusMaxConnections) {
      els.statusMaxConnections.value = String(config.maxConnectionsPerDownload || 4);
    }
    const enabled = Number(config.speedLimitKbps) > 0;
    if (els.statusSpeedToggle) {
      els.statusSpeedToggle.setAttribute("aria-checked", enabled ? "true" : "false");
    }
    if (els.statusSpeedUnit) {
      els.statusSpeedUnit.value = state.speedLimitUnit;
      els.statusSpeedUnit.disabled = !enabled;
    }
    if (els.statusSpeedValue) {
      els.statusSpeedValue.disabled = !enabled;
      els.statusSpeedValue.value = enabled
        ? formatSpeedLimitForUnit(config.speedLimitKbps, state.speedLimitUnit)
        : "0";
    }
  }

  function handleSpeedLimitToggle() {
    if (!els.statusSpeedToggle) {
      return;
    }
    const enabledNow = els.statusSpeedToggle.getAttribute("aria-checked") === "true";
    const nextEnabled = !enabledNow;
    els.statusSpeedToggle.setAttribute("aria-checked", nextEnabled ? "true" : "false");
    if (nextEnabled) {
      if (els.statusSpeedValue) {
        els.statusSpeedValue.disabled = false;
        const current = readSpeedInputKbps(state.speedLimitUnit);
        if (!Number.isFinite(current) || current <= 0) {
          const fallback =
            state.lastEnabledSpeedKbps > 0 ? state.lastEnabledSpeedKbps : 1024;
          els.statusSpeedValue.value = formatSpeedLimitForUnit(fallback, state.speedLimitUnit);
        }
      }
      if (els.statusSpeedUnit) {
        els.statusSpeedUnit.disabled = false;
      }
    } else {
      if (els.statusSpeedValue) {
        const previousKbps = readSpeedInputKbps(state.speedLimitUnit);
        if (Number.isFinite(previousKbps) && previousKbps > 0) {
          state.lastEnabledSpeedKbps = previousKbps;
        }
        els.statusSpeedValue.disabled = true;
        els.statusSpeedValue.value = "0";
      }
      if (els.statusSpeedUnit) {
        els.statusSpeedUnit.disabled = true;
      }
    }
    void applyRuntimeLimitsFromControls();
  }

  function handleSpeedUnitChange() {
    if (!els.statusSpeedUnit) {
      return;
    }
    const nextUnit = els.statusSpeedUnit.value === "MB" ? "MB" : "KB";
    const previousUnit = state.speedLimitUnit;
    if (nextUnit === previousUnit) {
      return;
    }
    const enabled = els.statusSpeedToggle
      ? els.statusSpeedToggle.getAttribute("aria-checked") === "true"
      : false;
    if (enabled && els.statusSpeedValue) {
      const currentKbps = readSpeedInputKbps(previousUnit);
      if (Number.isFinite(currentKbps) && currentKbps > 0) {
        state.lastEnabledSpeedKbps = currentKbps;
        els.statusSpeedValue.value = formatSpeedLimitForUnit(currentKbps, nextUnit);
      }
    }
    state.speedLimitUnit = nextUnit;
  }

  function readRuntimeLimitsFromControls() {
    const maxConcurrent = Number.parseInt(els.statusMaxConcurrent.value, 10);
    const maxConnections = els.statusMaxConnections
      ? Number.parseInt(els.statusMaxConnections.value, 10)
      : state.config.maxConnectionsPerDownload;
    const speedEnabled = els.statusSpeedToggle
      ? els.statusSpeedToggle.getAttribute("aria-checked") === "true"
      : false;
    const speedKbps = speedEnabled
      ? readSpeedInputKbps(state.speedLimitUnit)
      : 0;
    const invalidConcurrency =
      !Number.isFinite(maxConcurrent) || maxConcurrent < 1 || maxConcurrent > 8;
    const invalidConnections =
      !Number.isFinite(maxConnections) || maxConnections < 1 || maxConnections > 16;
    const invalidSpeed =
      speedEnabled &&
      (!Number.isFinite(speedKbps) || speedKbps < 0 || speedKbps > 1048576);
    if (invalidConcurrency || invalidConnections || invalidSpeed) {
      showToast(t("toast.runtimeLimitsInvalid"), "error");
      return null;
    }
    return {
      maxConcurrent,
      maxConnectionsPerDownload: maxConnections,
      speedLimitEnabled: speedEnabled,
      speedLimitKbps: speedKbps || 0,
    };
  }

  async function applyRuntimeLimitsFromControls() {
    if (state.runtimeLimitsBusy) {
      state.runtimeLimitsPending = true;
      return;
    }
    const payload = readRuntimeLimitsFromControls();
    if (!payload) {
      syncRuntimeLimitControls();
      return;
    }
    state.runtimeLimitsBusy = true;
    try {
      const result = await invoke("update_runtime_limits", {
        maxConcurrent: payload.maxConcurrent,
        maxConnectionsPerDownload: payload.maxConnectionsPerDownload,
        speedLimitEnabled: payload.speedLimitEnabled,
        speedLimitKbps: payload.speedLimitKbps,
      });
      state.config = normalizeConfig(result);
      if (payload.speedLimitEnabled && payload.speedLimitKbps > 0) {
        state.lastEnabledSpeedKbps = payload.speedLimitKbps;
      }
      syncPreferencesInputs();
      syncRuntimeLimitControls();
      updateConfigUi();
      updateConfigControls();
    } catch (error) {
      showToast(normalizeError(error), "error");
      syncRuntimeLimitControls();
    } finally {
      state.runtimeLimitsBusy = false;
      if (state.runtimeLimitsPending) {
        state.runtimeLimitsPending = false;
        void applyRuntimeLimitsFromControls();
      }
    }
  }

  function handleRuntimeLimitControlChange() {
    void applyRuntimeLimitsFromControls();
  }

  /* ---------------------------------------------------------------------
     Configuración
     --------------------------------------------------------------------- */

  function isConfigDirty() {
    const savedFolder = state.config.downloadDir || state.savedDownloadDir;
    const folderChanged = els.folderInput.value.trim() !== savedFolder.trim();
    return folderChanged || isPreferencesDirty();
  }

  function readPreferenceControls() {
    const concurrencyRaw = Number.parseInt(els.prefMaxConcurrent.value, 10);
    const maxConcurrentDownloads = Number.isFinite(concurrencyRaw)
      ? Math.max(1, Math.min(8, concurrencyRaw))
      : 2;
    const connectionsRaw = els.prefMaxConnections
      ? Number.parseInt(els.prefMaxConnections.value, 10)
      : 4;
    const maxConnectionsPerDownload = Number.isFinite(connectionsRaw)
      ? Math.max(1, Math.min(16, connectionsRaw))
      : 4;
    const speedRaw = Number.parseInt(els.prefSpeedLimit.value, 10);
    const speedLimitKbps = Number.isFinite(speedRaw)
      ? Math.max(0, Math.min(1048576, speedRaw))
      : 0;
    const qualityRaw = els.prefYoutubeQuality.value || "best";
    const defaultYoutubeQuality = ["best", "1080", "720", "audio"].includes(qualityRaw)
      ? qualityRaw
      : "best";
    const audioFormatRaw = els.prefAudioFormat ? els.prefAudioFormat.value : "mp3";
    const audioFormat = AUDIO_FORMATS.includes(audioFormatRaw) ? audioFormatRaw : "mp3";
    const audioQualityRaw = els.prefAudioQuality ? els.prefAudioQuality.value : "best";
    const audioQuality = AUDIO_QUALITIES.includes(audioQualityRaw) ? audioQualityRaw : "best";
    const maxExtractRaw = els.prefMaxExtractSize
      ? Number.parseInt(els.prefMaxExtractSize.value, 10)
      : 16;
    const maxExtractSizeGb = Number.isFinite(maxExtractRaw)
      ? Math.max(1, Math.min(256, maxExtractRaw))
      : 16;
    return {
      maxConcurrentDownloads,
      maxConnectionsPerDownload,
      speedLimitKbps,
      autoExtract: Boolean(els.prefAutoExtract && els.prefAutoExtract.checked),
      deleteAfterExtract: Boolean(
        els.prefDeleteAfterExtract && els.prefDeleteAfterExtract.checked
      ),
      createExtractSubfolder: Boolean(
        els.prefCreateExtractSubfolder && els.prefCreateExtractSubfolder.checked
      ),
      maxExtractSizeGb,
      organizeByPlatform: Boolean(els.prefOrganize.checked),
      minimizeToTray: Boolean(els.prefMinimizeTray.checked),
      notificationsEnabled: Boolean(els.prefNotifications.checked),
      clipboardMonitor: Boolean(els.prefClipboard.checked),
      clipboardAutoEnqueue: els.prefClipboardMode.value === "auto",
      defaultYoutubeQuality,
      audioFormat,
      audioQuality,
      embedMetadata: Boolean(els.prefEmbedMetadata && els.prefEmbedMetadata.checked),
      embedThumbnail: Boolean(els.prefEmbedThumbnail && els.prefEmbedThumbnail.checked),
      startWithWindows: Boolean(els.prefStartWindows && els.prefStartWindows.checked),
      autoCheckUpdates: Boolean(els.prefAutoUpdates && els.prefAutoUpdates.checked),
      language: normalizeLanguageSetting(els.prefLanguage ? els.prefLanguage.value : "auto"),
    };
  }

  function isPreferencesDirty() {
    if (!els.prefMaxConcurrent) {
      return false;
    }
    const prefs = readPreferenceControls();
    return (
      prefs.maxConcurrentDownloads !== state.config.maxConcurrentDownloads ||
      prefs.maxConnectionsPerDownload !== state.config.maxConnectionsPerDownload ||
      prefs.speedLimitKbps !== state.config.speedLimitKbps ||
      prefs.autoExtract !== Boolean(state.config.autoExtract) ||
      prefs.deleteAfterExtract !== Boolean(state.config.deleteAfterExtract) ||
      prefs.createExtractSubfolder !== (state.config.createExtractSubfolder !== false) ||
      prefs.maxExtractSizeGb !== (state.config.maxExtractSizeGb || 16) ||
      prefs.organizeByPlatform !== Boolean(state.config.organizeByPlatform) ||
      prefs.minimizeToTray !== Boolean(state.config.minimizeToTray) ||
      prefs.notificationsEnabled !== Boolean(state.config.notificationsEnabled) ||
      prefs.clipboardMonitor !== Boolean(state.config.clipboardMonitor) ||
      prefs.clipboardAutoEnqueue !== Boolean(state.config.clipboardAutoEnqueue) ||
      prefs.defaultYoutubeQuality !== state.config.defaultYoutubeQuality ||
      prefs.audioFormat !== (state.config.audioFormat || "mp3") ||
      prefs.audioQuality !== (state.config.audioQuality || "best") ||
      prefs.embedMetadata !== (state.config.embedMetadata !== false) ||
      prefs.embedThumbnail !== (state.config.embedThumbnail !== false) ||
      prefs.startWithWindows !== Boolean(state.config.startWithWindows) ||
      prefs.autoCheckUpdates !== (state.config.autoCheckUpdates !== false) ||
      prefs.language !== normalizeLanguageSetting(state.config.language)
    );
  }

  async function handleSavePixivToken() {
    if (state.pixivLoginSaving || state.pixivLoggingIn) {
      return;
    }
    const token = els.tokenInput ? els.tokenInput.value.trim() : "";
    if (!token) {
      showToast(t("toast.pixivTokenRequired"), "info");
      els.tokenInput.focus();
      return;
    }
    state.pixivLoginSaving = true;
    state.pixivLoginError = null;
    updateConfigUi();
    updateConfigControls();
    try {
      const result = await invoke("save_pixiv_token_manual", {
        refreshToken: token,
        clear: null,
      });
      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      els.tokenInput.value = "";
      showToast(t("toast.pixivTokenSaved"), "success");
    } catch (error) {
      state.pixivLoginError = t("accounts.saveTokenError");
      showToast(normalizeError(error), "error");
    } finally {
      state.pixivLoginSaving = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handleForgetToken() {
    if (state.pixivLoginSaving || state.pixivLoggingIn || !state.config.hasPixivToken) {
      return;
    }
    state.pixivLoginSaving = true;
    state.pixivLoginError = null;
    updateConfigUi();
    updateConfigControls();
    try {
      const result = await invoke("save_pixiv_token_manual", {
        refreshToken: null,
        clear: true,
      });
      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      if (els.tokenInput) {
        els.tokenInput.value = "";
      }
      showToast(t("toast.pixivTokenForgotten"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.pixivLoginSaving = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handlePixivLogin() {
    if (state.pixivLoggingIn || state.pixivLoginSaving) {
      return;
    }

    state.pixivLoggingIn = true;
    state.pixivLoginError = null;
    updateConfigUi();
    updateConfigControls();

    try {
      const result = await invoke("start_pixiv_login");
      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      state.pixivLoginError = null;
      if (els.tokenInput) {
        els.tokenInput.value = "";
      }
      showToast(t("toast.pixivLoginSuccess"), "success");
    } catch (error) {
      const message = normalizeError(error);
      const cancelled = /cancelad/i.test(message);
      state.pixivLoginError = cancelled ? t("accounts.loginCancelled") : t("accounts.loginError");
      showToast(message, cancelled ? "info" : "error");
    } finally {
      state.pixivLoggingIn = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handleConfigSubmit(event) {
    event.preventDefault();
    await persistConfig(false);
  }

  async function handleOpenDownloadsFolder() {
    const path =
      (els.folderInput && els.folderInput.value.trim()) ||
      state.config.downloadDir ||
      state.savedDownloadDir;
    if (!path) {
      showToast(t("toast.selectFolderFirst"), "info");
      return;
    }
    try {
      await invoke("open_folder", { path });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleBrowse() {
    if (state.pickingFolder || state.savingConfig) {
      return;
    }

    state.pickingFolder = true;
    updateConfigControls();
    try {
      const selected = await invoke("pick_folder");
      if (typeof selected === "string" && selected.trim()) {
        els.folderInput.value = selected;
        showView("config");
        updateConfigUi();
        showToast(t("toast.folderSelected"), "info");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.pickingFolder = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function persistConfig(silent) {
    if (state.savingConfig) {
      return false;
    }

    const downloadDir = els.folderInput.value.trim();
    if (!downloadDir) {
      showView("config");
      els.folderInput.focus();
      showToast(t("toast.selectFolder"), "error");
      return false;
    }
    const prefs = readPreferenceControls();
    const previousAutoCheckUpdates = state.config.autoCheckUpdates !== false;
    const previousDownloadDir = state.config.downloadDir;

    state.savingConfig = true;
    updateConfigControls();

    try {
      const result = await invoke("save_config", {
        downloadDir,
        refreshToken: null,
        clearRefreshToken: null,
        maxConcurrentDownloads: prefs.maxConcurrentDownloads,
        maxConnectionsPerDownload: prefs.maxConnectionsPerDownload,
        speedLimitKbps: prefs.speedLimitKbps,
        autoExtract: prefs.autoExtract,
        deleteAfterExtract: prefs.deleteAfterExtract,
        createExtractSubfolder: prefs.createExtractSubfolder,
        maxExtractSizeGb: prefs.maxExtractSizeGb,
        organizeByPlatform: prefs.organizeByPlatform,
        minimizeToTray: prefs.minimizeToTray,
        clipboardMonitor: prefs.clipboardMonitor,
        clipboardAutoEnqueue: prefs.clipboardAutoEnqueue,
        notificationsEnabled: prefs.notificationsEnabled,
        defaultYoutubeQuality: prefs.defaultYoutubeQuality,
        audioFormat: prefs.audioFormat,
        audioQuality: prefs.audioQuality,
        embedMetadata: prefs.embedMetadata,
        embedThumbnail: prefs.embedThumbnail,
        startWithWindows: prefs.startWithWindows,
        autoCheckUpdates: prefs.autoCheckUpdates,
        language: prefs.language,
      });

      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      if (state.config.downloadDir !== previousDownloadDir) {
        invalidateLibraryForDownloadDirChange();
      }
      state.pixivLoginError = null;
      els.folderInput.value = state.config.downloadDir;
      syncPreferencesInputs();
      syncRuntimeLimitControls();
      const nextAutoCheckUpdates = state.config.autoCheckUpdates !== false;
      if (nextAutoCheckUpdates !== previousAutoCheckUpdates) {
        if (nextAutoCheckUpdates) {
          scheduleAutoUpdateCheck();
        } else {
          clearAutoUpdateTimers();
        }
      }
      if (!silent) {
        showToast(t("toast.configSaved"), "success");
      }
      return true;
    } catch (error) {
      showView("config");
      showToast(normalizeError(error), "error");
      return false;
    } finally {
      state.savingConfig = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  function makeElement(tag, className, text) {
    const element = document.createElement(tag);
    if (className) {
      element.className = className;
    }
    if (text !== undefined && text !== null) {
      element.textContent = String(text);
    }
    return element;
  }

  const thumbnailLoadState = new WeakMap();
  const localThumbnailJobs = new WeakMap();

  function isValidThumbnailDataUri(value) {
    return (
      typeof value === "string" &&
      /^data:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/]+={0,2}$/.test(value.trim())
    );
  }

  function releaseThumbnail(thumbEl) {
    if (!thumbEl) {
      return;
    }
    const localJob = localThumbnailJobs.get(thumbEl);
    if (localJob) {
      if (localJob.observer) {
        localJob.observer.disconnect();
      }
      if (localJob.controller) {
        localJob.controller.abort();
      }
      if (localJob.blobUrl) {
        try {
          URL.revokeObjectURL(localJob.blobUrl);
        } catch (_error) {
          // La URL blob ya no estaba disponible.
        }
      }
      localThumbnailJobs.delete(thumbEl);
    }
    const state = thumbnailLoadState.get(thumbEl);
    if (state) {
      state.controller.abort();
      thumbnailLoadState.delete(thumbEl);
    }
    thumbEl.hidden = true;
    thumbEl.removeAttribute("src");
    thumbEl.classList.remove("is-loaded");
    const container = thumbEl.parentElement;
    if (container) {
      container.classList.remove("has-thumb");
    }
    delete thumbEl.dataset.thumbUrl;
    delete thumbEl.dataset.thumbState;
  }

  function releaseThumbnailsIn(container) {
    if (!container) {
      return;
    }
    for (const thumb of container.querySelectorAll(".item-thumb")) {
      releaseThumbnail(thumb);
    }
  }

  function fetchThumbnailData(url) {
    const cached = state.thumbnailDataCache.get(url);
    if (isValidThumbnailDataUri(cached)) {
      return Promise.resolve(cached);
    }
    const pending = state.thumbnailPending.get(url);
    if (pending) {
      return pending;
    }
    const request = invoke("get_thumbnail_data", { url })
      .then((dataUri) => {
        if (!isValidThumbnailDataUri(dataUri)) {
          return null;
        }
        const trimmedUri = dataUri.trim();
        state.thumbnailDataCache.set(url, trimmedUri);
        if (state.thumbnailDataCache.size > 400) {
          const oldest = state.thumbnailDataCache.keys().next().value;
          if (oldest !== undefined) {
            state.thumbnailDataCache.delete(oldest);
          }
        }
        return trimmedUri;
      })
      .catch(() => null)
      .finally(() => {
        state.thumbnailPending.delete(url);
      });
    state.thumbnailPending.set(url, request);
    return request;
  }

  async function loadThumbnailData(thumbEl, url) {
    const cached = state.thumbnailDataCache.get(url);
    if (isValidThumbnailDataUri(cached)) {
      const container = thumbEl.parentElement;
      thumbEl.dataset.thumbState = "loaded";
      thumbEl.hidden = false;
      thumbEl.classList.add("is-loaded");
      if (container) {
        container.classList.add("has-thumb");
      }
      thumbEl.src = cached;
      return;
    }
    const controller = new AbortController();
    thumbnailLoadState.set(thumbEl, { controller, url });
    try {
      const trimmedUri = await fetchThumbnailData(url);
      if (thumbnailLoadState.get(thumbEl)?.controller !== controller) {
        return;
      }
      if (!isValidThumbnailDataUri(trimmedUri)) {
        thumbnailLoadState.delete(thumbEl);
        thumbEl.dataset.thumbState = "failed";
        scheduleLocalThumbnailLoad(thumbEl);
        return;
      }
      const container = thumbEl.parentElement;
      thumbEl.addEventListener(
        "load",
        () => {
          if (thumbnailLoadState.get(thumbEl)?.controller !== controller) {
            return;
          }
          thumbEl.dataset.thumbState = "loaded";
          thumbEl.hidden = false;
          thumbEl.classList.add("is-loaded");
          if (container) {
            container.classList.add("has-thumb");
          }
        },
        { once: true, signal: controller.signal }
      );
      thumbEl.addEventListener(
        "error",
        () => {
          if (thumbnailLoadState.get(thumbEl)?.controller !== controller) {
            return;
          }
          releaseThumbnail(thumbEl);
          thumbEl.dataset.thumbUrl = url;
          thumbEl.dataset.thumbState = "failed";
          scheduleLocalThumbnailLoad(thumbEl);
        },
        { once: true, signal: controller.signal }
      );
      thumbEl.hidden = false;
      thumbEl.src = trimmedUri;
    } catch (_error) {
      if (thumbnailLoadState.get(thumbEl)?.controller === controller) {
        thumbnailLoadState.delete(thumbEl);
        thumbEl.dataset.thumbState = "failed";
        scheduleLocalThumbnailLoad(thumbEl);
      }
    }
  }

  function localThumbnailDataUriToBlob(dataUri) {
    const match = /^data:(image\/[a-z0-9.+-]+);base64,(.+)$/i.exec(String(dataUri || "").trim());
    if (!match) {
      return null;
    }
    try {
      const binary = window.atob(match[2]);
      const bytes = new Uint8Array(binary.length);
      for (let index = 0; index < binary.length; index += 1) {
        bytes[index] = binary.charCodeAt(index);
      }
      return new Blob([bytes], { type: match[1] });
    } catch (_error) {
      return null;
    }
  }

  async function loadLocalThumbnail(thumbEl, job) {
    if (localThumbnailJobs.get(thumbEl) !== job || job.loading || job.loaded) {
      return;
    }
    job.loading = true;
    const controller = new AbortController();
    job.controller = controller;
    try {
      const cacheKey =
        job.kind === "library" ? "library-thumb:" + job.key : "local-thumb:" + job.key;
      let dataUri = state.thumbnailDataCache.get(cacheKey);
      if (!isValidThumbnailDataUri(dataUri)) {
        dataUri =
          job.kind === "library"
            ? await invoke("get_library_item_thumbnail", { relativePath: job.key })
            : await invoke("get_local_task_thumbnail", { taskId: job.key });
        if (localThumbnailJobs.get(thumbEl) !== job || controller.signal.aborted) {
          return;
        }
        if (!isValidThumbnailDataUri(dataUri)) {
          job.loading = false;
          thumbEl.dataset.thumbState = "failed";
          return;
        }
        dataUri = dataUri.trim();
        state.thumbnailDataCache.set(cacheKey, dataUri);
        if (state.thumbnailDataCache.size > 400) {
          const oldest = state.thumbnailDataCache.keys().next().value;
          if (oldest !== undefined) {
            state.thumbnailDataCache.delete(oldest);
          }
        }
      }
      let source = dataUri.trim();
      const blob = localThumbnailDataUriToBlob(source);
      if (blob) {
        try {
          const blobUrl = URL.createObjectURL(blob);
          job.blobUrl = blobUrl;
          source = blobUrl;
        } catch (_error) {
          job.blobUrl = null;
        }
      }
      const container = thumbEl.parentElement;
      thumbEl.dataset.thumbState = "loaded";
      thumbEl.hidden = false;
      thumbEl.classList.add("is-loaded");
      if (container) {
        container.classList.add("has-thumb");
      }
      thumbEl.src = source;
      job.loaded = true;
      job.loading = false;
    } catch (_error) {
      if (localThumbnailJobs.get(thumbEl) === job) {
        job.loading = false;
        thumbEl.dataset.thumbState = "failed";
      }
    }
  }

  function scheduleLocalThumbnailLoad(thumbEl) {
    const libraryPath = thumbEl && thumbEl.dataset ? thumbEl.dataset.localLibraryPath : "";
    const taskId = thumbEl && thumbEl.dataset ? thumbEl.dataset.localTaskId : "";
    if (!thumbEl || !thumbEl.dataset || (!libraryPath && !taskId)) {
      return;
    }
    const existing = localThumbnailJobs.get(thumbEl);
    if (existing && (existing.observer || existing.loading || existing.loaded)) {
      return;
    }
    const job = {
      kind: libraryPath ? "library" : "task",
      key: libraryPath || taskId,
      observer: null,
      controller: null,
      blobUrl: null,
      loading: false,
      loaded: false,
    };
    localThumbnailJobs.set(thumbEl, job);
    if (typeof window.IntersectionObserver === "function") {
      const target = thumbEl.parentElement || thumbEl;
      const observer = new window.IntersectionObserver(
        (entries) => {
          if (entries.some((entry) => entry.isIntersecting || entry.intersectionRatio > 0)) {
            observer.disconnect();
            job.observer = null;
            if (localThumbnailJobs.get(thumbEl) === job) {
              void loadLocalThumbnail(thumbEl, job);
            }
          }
        },
        { root: null, rootMargin: "80px" }
      );
      job.observer = observer;
      observer.observe(target);
      return;
    }
    void loadLocalThumbnail(thumbEl, job);
  }

  function applyThumbnail(thumbEl, rawUrl) {
    if (!thumbEl) {
      return;
    }
    const url =
      typeof rawUrl === "string" && /^https:\/\//i.test(rawUrl.trim())
        ? rawUrl.trim()
        : "";
    if (!url) {
      if (thumbEl.dataset.thumbUrl || thumbEl.getAttribute("src")) {
        releaseThumbnail(thumbEl);
      }
      scheduleLocalThumbnailLoad(thumbEl);
      return;
    }
    if (
      thumbEl.dataset.thumbUrl === url &&
      ["loading", "loaded", "failed"].includes(thumbEl.dataset.thumbState || "")
    ) {
      return;
    }
    releaseThumbnail(thumbEl);
    thumbEl.dataset.thumbUrl = url;
    thumbEl.dataset.thumbState = "loading";
    void loadThumbnailData(thumbEl, url);
  }

  async function handleClearThumbnailCache() {
    const button = els.clearThumbnailCacheBtn;
    if (!button || button.disabled) {
      return;
    }
    button.disabled = true;
    try {
      const removed = await invoke("clear_thumbnail_cache");
      state.thumbnailDataCache.clear();
      state.thumbnailPending.clear();
      const count = Number(removed) || 0;
      showToast(t("toast.thumbnailCacheCleared", { count }), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      button.disabled = false;
    }
  }

  function applyLinkGrabberPackages(packages) {
    state.linkPackages = Array.isArray(packages)
      ? packages.filter((item) => item && typeof item.id === "string")
      : [];
    const validIds = new Set(state.linkPackages.map((item) => item.id));
    for (const id of Array.from(state.grabberExpanded)) {
      if (!validIds.has(id)) {
        state.grabberExpanded.delete(id);
      }
    }
    for (const id of Array.from(state.grabberSelectedIds)) {
      if (!validIds.has(id)) {
        state.grabberSelectedIds.delete(id);
      }
    }
    if (state.grabberSelectionAnchor && !validIds.has(state.grabberSelectionAnchor)) {
      state.grabberSelectionAnchor = null;
    }
    updateLinkGrabberUi();
  }

  function updateLinkGrabberUi() {
    if (state.uiSuspended) {
      state.grabberDirty = true;
      return;
    }
    state.grabberDirty = false;
    const totalLinks = state.linkPackages.reduce(
      (sum, item) => sum + (Array.isArray(item.tasks) ? item.tasks.length : 0),
      0
    );
    if (els.navGrabberCount) {
      setText(els.navGrabberCount, String(totalLinks));
      setHidden(els.navGrabberCount, totalLinks === 0);
    }
    if (!els.grabberList) {
      return;
    }
    if (els.grabberStartAllBtn) {
      els.grabberStartAllBtn.disabled = state.linkPackages.length === 0;
    }
    if (els.grabberClearBtn) {
      els.grabberClearBtn.disabled = state.linkPackages.length === 0;
    }
    renderLinkGrabberList();
    updateGrabberSelectionUi();
  }

  function updateGrabberSelectionUi() {
    const validIds = new Set(state.linkPackages.map((item) => item.id));
    for (const id of Array.from(state.grabberSelectedIds)) {
      if (!validIds.has(id)) {
        state.grabberSelectedIds.delete(id);
      }
    }
    if (state.grabberSelectionAnchor && !validIds.has(state.grabberSelectionAnchor)) {
      state.grabberSelectionAnchor = null;
    }
    if (els.grabberList) {
      for (const card of els.grabberList.querySelectorAll(".grabber-package")) {
        const packageId = card.dataset.packageId || "";
        const selected = state.grabberSelectedIds.has(packageId);
        card.classList.toggle("is-selected", selected);
        const checkbox = card.querySelector(".grabber-package-checkbox");
        if (checkbox && checkbox.checked !== selected) {
          checkbox.checked = selected;
        }
      }
    }
    const total = state.linkPackages.length;
    const count = state.grabberSelectedIds.size;
    if (els.grabberSelectAllCheckbox) {
      els.grabberSelectAllCheckbox.disabled = total === 0 || state.grabberBatchBusy;
      els.grabberSelectAllCheckbox.checked = total > 0 && count === total;
      els.grabberSelectAllCheckbox.indeterminate = count > 0 && count < total;
    }
    if (els.grabberBatchBar) {
      setHidden(els.grabberBatchBar, count === 0);
      if (count > 0) {
        setText(
          els.grabberBatchCount,
          count === 1
            ? t("linkgrabber.selectedOne")
            : t("linkgrabber.selectedMany", { count })
        );
        setText(els.grabberStartSelectedBtn, t("linkgrabber.startSelected", { count }));
        setText(els.grabberRemoveSelectedBtn, t("linkgrabber.removeSelected", { count }));
        if (els.grabberStartSelectedBtn) {
          els.grabberStartSelectedBtn.disabled = state.grabberBatchBusy;
        }
        if (els.grabberRemoveSelectedBtn) {
          els.grabberRemoveSelectedBtn.disabled = state.grabberBatchBusy;
        }
        if (els.grabberClearSelectionBtn) {
          els.grabberClearSelectionBtn.disabled = state.grabberBatchBusy;
        }
      }
    }
  }

  function handleGrabberPackageSelectionClick(packageId, checked, shiftKey) {
    const ids = state.linkPackages.map((item) => item.id);
    const anchor = state.grabberSelectionAnchor;
    if (shiftKey && anchor && anchor !== packageId) {
      const from = ids.indexOf(anchor);
      const to = ids.indexOf(packageId);
      if (from !== -1 && to !== -1) {
        const start = Math.min(from, to);
        const end = Math.max(from, to);
        for (let index = start; index <= end; index += 1) {
          if (checked) {
            state.grabberSelectedIds.add(ids[index]);
          } else {
            state.grabberSelectedIds.delete(ids[index]);
          }
        }
      }
    } else if (checked) {
      state.grabberSelectedIds.add(packageId);
    } else {
      state.grabberSelectedIds.delete(packageId);
    }
    state.grabberSelectionAnchor = packageId;
    updateGrabberSelectionUi();
  }

  function handleGrabberSelectAllChange() {
    const checked = Boolean(els.grabberSelectAllCheckbox && els.grabberSelectAllCheckbox.checked);
    state.grabberSelectedIds.clear();
    if (checked) {
      for (const pkg of state.linkPackages) {
        state.grabberSelectedIds.add(pkg.id);
      }
    }
    state.grabberSelectionAnchor = null;
    updateGrabberSelectionUi();
  }

  function clearGrabberSelection() {
    state.grabberSelectedIds.clear();
    state.grabberSelectionAnchor = null;
    updateGrabberSelectionUi();
  }

  async function handleStartSelectedGrabber() {
    if (state.grabberBatchBusy) {
      return;
    }
    const ids = Array.from(state.grabberSelectedIds).filter((id) =>
      state.linkPackages.some((pkg) => pkg.id === id)
    );
    if (ids.length === 0) {
      return;
    }
    state.grabberBatchBusy = true;
    updateGrabberSelectionUi();
    try {
      const moved = await invoke("start_linkgrabber_packages", { packageIds: ids });
      const count = Number(moved) || 0;
      state.grabberSelectedIds.clear();
      state.grabberSelectionAnchor = null;
      if (count > 0) {
        const selectedSet = new Set(ids);
        applyLinkGrabberPackages(
          state.linkPackages.filter((pkg) => !selectedSet.has(pkg.id))
        );
        showView("downloads");
      }
      showToast(
        count > 0
          ? count === 1
            ? t("toast.grabberMovedOne")
            : t("toast.grabberMovedMany", { count })
          : t("toast.grabberEmpty"),
        count > 0 ? "success" : "info"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.grabberBatchBusy = false;
      updateGrabberSelectionUi();
    }
  }

  async function handleRemoveSelectedGrabber() {
    if (state.grabberBatchBusy) {
      return;
    }
    const ids = Array.from(state.grabberSelectedIds).filter((id) =>
      state.linkPackages.some((pkg) => pkg.id === id)
    );
    if (ids.length === 0) {
      return;
    }
    state.grabberBatchBusy = true;
    updateGrabberSelectionUi();
    try {
      const removed = Number(await invoke("remove_linkgrabber_packages", { packageIds: ids })) || 0;
      state.grabberSelectedIds.clear();
      state.grabberSelectionAnchor = null;
      if (removed > 0) {
        const selectedSet = new Set(ids);
        applyLinkGrabberPackages(
          state.linkPackages.filter((pkg) => !selectedSet.has(pkg.id))
        );
      }
      showToast(
        removed === 1
          ? t("toast.grabberSelectedRemovedOne")
          : removed > 1
            ? t("toast.grabberSelectedRemovedMany", { count: removed })
            : t("toast.grabberEmpty"),
        removed > 0 ? "success" : "info"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.grabberBatchBusy = false;
      updateGrabberSelectionUi();
    }
  }

  async function handleStartGrabberPackage(packageId) {
    try {
      const moved = await invoke("start_linkgrabber_package", { packageId });
      const count = Number(moved) || 0;
      if (count > 0) {
        showView("downloads");
      }
      showToast(
        count === 1
          ? t("toast.grabberMovedOne")
          : t("toast.grabberMovedMany", { count }),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleChangeGrabberFolder(pkg) {
    try {
      const selected = await invoke("pick_folder");
      if (typeof selected === "string" && selected.trim()) {
        const result = await invoke("update_linkgrabber_package", {
          packageId: pkg.id,
          destDir: selected.trim(),
        });
        if (Array.isArray(result)) {
          applyLinkGrabberPackages(result);
        }
        showToast(t("toast.grabberFolderUpdated"), "success");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleRemoveGrabberPackage(packageId) {
    try {
      const result = await invoke("remove_linkgrabber_package", { packageId });
      if (Array.isArray(result)) {
        applyLinkGrabberPackages(result);
      }
      showToast(t("toast.grabberPackageRemoved"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleRemoveGrabberTask(packageId, taskId) {
    try {
      const result = await invoke("remove_linkgrabber_task", { packageId, taskId });
      if (Array.isArray(result)) {
        applyLinkGrabberPackages(result);
      }
      showToast(t("toast.grabberFileRemoved"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleStartAllGrabber() {
    try {
      const moved = await invoke("start_all_linkgrabber");
      const count = Number(moved) || 0;
      if (count > 0) {
        showView("downloads");
      }
      showToast(
        count > 0
          ? count === 1
            ? t("toast.grabberMovedOne")
            : t("toast.grabberMovedMany", { count })
          : t("toast.grabberEmpty"),
        count > 0 ? "success" : "info"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleClearGrabber() {
    try {
      const result = await invoke("clear_linkgrabber");
      if (Array.isArray(result)) {
        applyLinkGrabberPackages(result);
      }
      showToast(t("toast.grabberCleared"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleSendToGrabber() {
    if (state.adding) {
      return;
    }
    const rawText = els.urlInput.value;
    const urls = getInputUrls();
    if (urls.length === 0) {
      showToast(t("toast.captureAtLeastOne"), "info");
      els.urlInput.focus();
      return;
    }
    const quality =
      YTDLP_PLATFORMS.includes(state.detectedPlatform) && els.youtubeQuality
        ? els.youtubeQuality.value
        : null;
    const audioOptions = selectedAudioOptions();

    // Cerrar el modal de inmediato y resolver el lote en segundo plano.
    resetDownloadModalComposer();
    closeNewDownloadModal();
    setAdding(false);
    showToast(t("toast.omnibarResolving"), "info");

    void (async () => {
      try {
        if (isConfigDirty()) {
          const saved = await persistConfig(true);
          if (!saved) {
            return;
          }
        }
        const result = await invoke("capture_urls", {
          text: rawText,
          quality,
          ...audioOptions,
        });
        const packages = Number(result && result.packages) || 0;
        const failed = Number(result && result.failed) || 0;
        if (packages <= 0) {
          showToast(
            failed > 0
              ? t("toast.grabberCaptureFailedSkipped", { failed })
              : t("toast.grabberCaptureFailedNone"),
            "error"
          );
          return;
        }
        showToast(
          packages === 1
            ? failed > 0
              ? t("toast.grabberCapturedOneSkipped", { failed })
              : t("toast.grabberCapturedOne")
            : failed > 0
              ? t("toast.grabberCapturedManySkipped", { count: packages, failed })
              : t("toast.grabberCapturedMany", { count: packages }),
          "success"
        );
      } catch (error) {
        const message = normalizeError(error);
        showToast(message, "error");
        if (/refresh_token|token|iniciar sesión|sesión/i.test(message)) {
          showView("accounts");
        }
      }
    })();
  }

  function handleLinkGrabberCaptureResult(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const raw = typeof payload.message === "string" ? payload.message.trim() : "";
    const message = localizeErrorMessage(raw, "");
    if (message) {
      showToast(message, payload.success ? "success" : "info");
    }
  }

  function buildGrabberPackageElement(pkg, taskRowBudget) {
    const tasks = Array.isArray(pkg.tasks) ? pkg.tasks : [];
    const expanded = state.grabberExpanded.has(pkg.id);
    const card = makeElement("article", "grabber-package glass");
    card.dataset.packageId = pkg.id;
    if (state.grabberSelectedIds.has(pkg.id)) {
      card.classList.add("is-selected");
    }

    const head = makeElement("div", "grabber-package-head");
    const selectLabel = makeElement("label", "select-check grabber-select");
    selectLabel.title = t("linkgrabber.selectPackageTitle");
    const selectCheckbox = makeElement("input", "grabber-package-checkbox");
    selectCheckbox.type = "checkbox";
    selectCheckbox.checked = state.grabberSelectedIds.has(pkg.id);
    selectCheckbox.setAttribute(
      "aria-label",
      t("linkgrabber.selectPackageAria", {
        title: typeof pkg.title === "string" && pkg.title.trim() ? pkg.title.trim() : pkg.id,
      })
    );
    selectCheckbox.addEventListener("click", (event) => {
      event.stopPropagation();
      handleGrabberPackageSelectionClick(pkg.id, selectCheckbox.checked, event.shiftKey);
    });
    selectLabel.appendChild(selectCheckbox);
    head.appendChild(selectLabel);
    const thumbWrap = makeElement("div", "grabber-package-thumb task-icon");
    if (els.thumbFallbackTemplate && els.thumbFallbackTemplate.content) {
      thumbWrap.appendChild(els.thumbFallbackTemplate.content.cloneNode(true));
    }
    const thumbImg = makeElement("img", "item-thumb grabber-thumb");
    thumbImg.alt = "";
    thumbImg.loading = "lazy";
    thumbImg.decoding = "async";
    thumbImg.hidden = true;
    thumbWrap.appendChild(thumbImg);
    head.appendChild(thumbWrap);
    head.appendChild(
      makeElement("span", "provider-badge " + providerClass(pkg.platform), pkg.platform || "yt-dlp")
    );
    const titleRow = makeElement("div", "grabber-package-title-row");
    const titleInput = makeElement("input", "text-input grabber-title-input");
    titleInput.type = "text";
    titleInput.value = typeof pkg.title === "string" ? pkg.title : "";
    titleInput.setAttribute("aria-label", t("linkgrabber.titleAria"));
    titleInput.addEventListener("change", async () => {
      const value = titleInput.value.trim();
      if (!value) {
        titleInput.value = pkg.title || "";
        showToast(t("toast.packageNameEmpty"), "info");
        return;
      }
      try {
        const result = await invoke("update_linkgrabber_package", {
          packageId: pkg.id,
          title: value,
        });
        if (Array.isArray(result)) {
          applyLinkGrabberPackages(result);
        }
        showToast(t("toast.packageNameUpdated"), "success");
      } catch (error) {
        titleInput.value = pkg.title || "";
        showToast(normalizeError(error), "error");
      }
    });
    titleRow.appendChild(titleInput);
    head.appendChild(titleRow);
    card.appendChild(head);

    card.appendChild(
      makeElement(
        "p",
        "grabber-package-meta",
        tasks.length === 1
          ? t("linkgrabber.metaOne", { count: tasks.length, dir: pkg.destDir || "" })
          : t("linkgrabber.metaMany", { count: tasks.length, dir: pkg.destDir || "" })
      )
    );

    const controls = makeElement("div", "grabber-package-controls");
    if (pkg.quality !== null && pkg.quality !== undefined && pkg.quality !== "") {
      const qualitySelect = makeElement(
        "select",
        "youtube-quality-select grabber-package-quality"
      );
      qualitySelect.setAttribute("aria-label", t("linkgrabber.qualityAria"));
      for (const [value, label] of [
        ["best", t("linkgrabber.qualityBest")],
        ["1080", t("linkgrabber.quality1080")],
        ["720", t("linkgrabber.quality720")],
        ["audio", t("linkgrabber.qualityAudio")],
      ]) {
        const option = makeElement("option", null, label);
        option.value = value;
        qualitySelect.appendChild(option);
      }
      qualitySelect.value = pkg.quality;
      qualitySelect.addEventListener("change", async () => {
        try {
          const payload = { packageId: pkg.id, quality: qualitySelect.value };
          if (qualitySelect.value === "audio") {
            payload.audioFormat =
              pkg.audioFormat || pkg.audio_format || state.config.audioFormat || "mp3";
            payload.audioQuality =
              pkg.audioQuality || pkg.audio_quality || state.config.audioQuality || "best";
          }
          const result = await invoke("update_linkgrabber_package", payload);
          if (Array.isArray(result)) {
            applyLinkGrabberPackages(result);
          }
          showToast(t("toast.packageQualityUpdated"), "success");
        } catch (error) {
          showToast(normalizeError(error), "error");
        }
      });
      controls.appendChild(qualitySelect);

      const isAudioPackage =
        pkg.quality === "audio" || Boolean(pkg.audioOnly) || Boolean(pkg.audio_only);
      if (isAudioPackage) {
        const formatValue = pkg.audioFormat || pkg.audio_format || state.config.audioFormat || "mp3";
        const formatSelect = makeElement(
          "select",
          "youtube-quality-select grabber-package-audio-format"
        );
        formatSelect.setAttribute("aria-label", t("linkgrabber.audioFormatAria"));
        for (const [value, label] of [
          ["mp3", t("downloads.audioFormatMp3")],
          ["m4a", t("downloads.audioFormatM4a")],
          ["opus", t("downloads.audioFormatOpus")],
          ["flac", t("downloads.audioFormatFlac")],
        ]) {
          const option = makeElement("option", null, label);
          option.value = value;
          formatSelect.appendChild(option);
        }
        formatSelect.value = AUDIO_FORMATS.includes(formatValue) ? formatValue : "mp3";
        formatSelect.addEventListener("change", async () => {
          try {
            const result = await invoke("update_linkgrabber_package", {
              packageId: pkg.id,
              audioFormat: formatSelect.value,
            });
            if (Array.isArray(result)) {
              applyLinkGrabberPackages(result);
            }
            showToast(t("toast.packageQualityUpdated"), "success");
          } catch (error) {
            showToast(normalizeError(error), "error");
          }
        });
        controls.appendChild(formatSelect);

        const bitrateValue =
          pkg.audioQuality || pkg.audio_quality || state.config.audioQuality || "best";
        const qualityAudioSelect = makeElement(
          "select",
          "youtube-quality-select grabber-package-audio-quality"
        );
        qualityAudioSelect.setAttribute("aria-label", t("linkgrabber.audioQualityAria"));
        for (const [value, label] of [
          ["best", t("downloads.audioQualityBest")],
          ["320", t("downloads.audioQuality320")],
          ["192", t("downloads.audioQuality192")],
          ["128", t("downloads.audioQuality128")],
        ]) {
          const option = makeElement("option", null, label);
          option.value = value;
          qualityAudioSelect.appendChild(option);
        }
        qualityAudioSelect.value = AUDIO_QUALITIES.includes(bitrateValue)
          ? bitrateValue
          : "best";
        qualityAudioSelect.addEventListener("change", async () => {
          try {
            const result = await invoke("update_linkgrabber_package", {
              packageId: pkg.id,
              audioQuality: qualityAudioSelect.value,
            });
            if (Array.isArray(result)) {
              applyLinkGrabberPackages(result);
            }
            showToast(t("toast.packageQualityUpdated"), "success");
          } catch (error) {
            showToast(normalizeError(error), "error");
          }
        });
        controls.appendChild(qualityAudioSelect);
      }
    }

    const startBtn = makeElement("button", "btn btn-primary btn-tiny", t("linkgrabber.startPackage"));
    startBtn.type = "button";
    startBtn.addEventListener("click", () => handleStartGrabberPackage(pkg.id));
    controls.appendChild(startBtn);

    const folderBtn = makeElement("button", "btn btn-glass btn-tiny", t("linkgrabber.changeFolder"));
    folderBtn.type = "button";
    folderBtn.addEventListener("click", () => handleChangeGrabberFolder(pkg));
    controls.appendChild(folderBtn);

    const expandBtn = makeElement(
      "button",
      "btn btn-ghost btn-tiny",
      expanded
        ? t("linkgrabber.hideFiles")
        : t("linkgrabber.filesCount", { count: tasks.length })
    );
    expandBtn.type = "button";
    expandBtn.addEventListener("click", () => {
      if (state.grabberExpanded.has(pkg.id)) {
        state.grabberExpanded.delete(pkg.id);
      } else {
        state.grabberExpanded.add(pkg.id);
      }
      renderLinkGrabberList();
    });
    controls.appendChild(expandBtn);

    const removeBtn = makeElement("button", "btn btn-ghost btn-tiny", t("linkgrabber.removePackage"));
    removeBtn.type = "button";
    removeBtn.addEventListener("click", () => handleRemoveGrabberPackage(pkg.id));
    controls.appendChild(removeBtn);
    card.appendChild(controls);

    const taskList = makeElement("div", "grabber-package-tasks");
    taskList.hidden = !expanded;
    let renderedRows = 0;
    if (expanded) {
      const allowedRows = Math.max(0, Math.floor(Number(taskRowBudget) || 0));
      const visibleTasks = tasks.slice(0, allowedRows);
      for (const task of visibleTasks) {
        const row = makeElement("div", "grabber-task-row");
        row.appendChild(
          makeElement(
            "span",
            "grabber-task-name",
            task && (task.file_name || task.title)
              ? task.file_name || task.title
              : t("common.fileWord")
          )
        );
        const removeTaskBtn = makeElement("button", "btn btn-ghost btn-tiny", t("linkgrabber.removeFile"));
        removeTaskBtn.type = "button";
        removeTaskBtn.addEventListener("click", () =>
          handleRemoveGrabberTask(pkg.id, task.id)
        );
        row.appendChild(removeTaskBtn);
        taskList.appendChild(row);
        renderedRows += 1;
      }
      if (tasks.length > visibleTasks.length) {
        taskList.appendChild(
          makeElement(
            "p",
            "grabber-task-truncated",
            t("linkgrabber.tasksTruncated", {
              shown: visibleTasks.length,
              total: tasks.length,
            })
          )
        );
      }
    }
    card.appendChild(taskList);
    const firstTaskThumbnail = tasks.find(
      (task) => task && typeof task.thumbnail_url === "string" && task.thumbnail_url.trim()
    );
    const packageThumbnail =
      pkg.thumbnailUrl ||
      pkg.thumbnail_url ||
      (firstTaskThumbnail ? firstTaskThumbnail.thumbnail_url : "");
    applyThumbnail(thumbImg, packageThumbnail);
    return { element: card, renderedRows };
  }

  function changeLinkGrabberPage(delta) {
    const pageCount = Math.max(1, state.linkGrabberPageCount || 1);
    const next = Math.max(0, Math.min(pageCount - 1, state.linkGrabberPage + delta));
    if (next === state.linkGrabberPage) {
      return;
    }
    state.linkGrabberPage = next;
    renderLinkGrabberList();
    if (els.mainBody) {
      els.mainBody.scrollTop = 0;
    }
  }

  function renderLinkGrabberList() {
    if (!els.grabberList) {
      return;
    }
    if (state.uiSuspended) {
      state.grabberDirty = true;
      return;
    }
    const total = state.linkPackages.length;
    const hasPackages = total > 0;
    setHidden(els.grabberEmpty, hasPackages);
    setHidden(els.grabberList, !hasPackages);
    const pageCount = Math.max(1, Math.ceil(total / GRABBER_PAGE_SIZE));
    state.linkGrabberPageCount = pageCount;
    state.linkGrabberPage = Math.max(0, Math.min(state.linkGrabberPage, pageCount - 1));
    releaseThumbnailsIn(els.grabberList);
    els.grabberList.replaceChildren();
    if (!hasPackages) {
      setHidden(els.grabberPagination, true);
      return;
    }

    const start = state.linkGrabberPage * GRABBER_PAGE_SIZE;
    const pagePackages = state.linkPackages.slice(start, start + GRABBER_PAGE_SIZE);
    let remainingTaskRows = Math.max(0, GRABBER_MAX_ROWS_PER_PAGE - pagePackages.length);
    for (const pkg of pagePackages) {
      const rendered = buildGrabberPackageElement(pkg, remainingTaskRows);
      remainingTaskRows = Math.max(0, remainingTaskRows - rendered.renderedRows);
      els.grabberList.appendChild(rendered.element);
    }

    if (els.grabberPagination) {
      const show = total > GRABBER_PAGE_SIZE;
      setHidden(els.grabberPagination, !show);
      if (show) {
        const from = start + 1;
        const to = start + pagePackages.length;
        setText(
          els.grabberPageInfo,
          t("common.paginationInfo", {
            from,
            to,
            total,
            page: state.linkGrabberPage + 1,
            pages: pageCount,
          })
        );
        if (els.grabberPrevPage) {
          els.grabberPrevPage.disabled = state.linkGrabberPage <= 0;
        }
        if (els.grabberNextPage) {
          els.grabberNextPage.disabled = state.linkGrabberPage >= pageCount - 1;
        }
      }
    }
  }

  function updateConfigUi() {
    if (!els.folderInput) {
      return;
    }
    if (els.tokenInput) {
      els.tokenInput.placeholder = state.config.hasPixivToken
        ? t("accounts.pixivTokenStoredPlaceholder")
        : t("accounts.pixivTokenPlaceholder");
    }
    setHidden(els.forgetTokenBtn, !state.config.hasPixivToken);

    const dirty = isConfigDirty();
    els.configDirty.classList.toggle("is-dirty", dirty);
    els.configDirty.classList.toggle("is-ready", !dirty);
    setText(els.configDirty, dirty ? t("settings.dirty") : t("settings.clean"));

    updatePixivLoginUi();
    updateXLoginUi();
    updateAccountsUi();
    updateFfmpegUi();
    updateArchivePasswordsUi();
    updateModalContext();
    updateNavConfigIndicator();
  }

  function updatePixivLoginUi() {
    if (!els.pixivLoginStatus) {
      return;
    }

    const status = els.pixivLoginStatus;
    status.classList.remove("is-idle", "is-pending", "is-ready", "is-error");

    let stateKey = "idle";
    let label = t("accounts.pixivNoSession");
    if (state.pixivLoggingIn) {
      stateKey = "pending";
      label = t("accounts.waitingLogin");
    } else if (state.pixivLoginError) {
      stateKey = "error";
      label = state.pixivLoginError;
    } else if (state.config.hasPixivToken) {
      stateKey = "ready";
      label = t("common.pixivReady");
    }

    status.classList.add(`is-${stateKey}`);
    setText(els.pixivLoginStatusText, label);
  }

  function updateXLoginUi() {
    if (!els.accountsXLoginStatus) {
      return;
    }
    const status = els.accountsXLoginStatus;
    status.classList.remove("is-idle", "is-pending", "is-ready", "is-error");

    let stateKey = "idle";
    let label = t("accounts.xNoSession");
    if (state.xLoggingIn) {
      stateKey = "pending";
      label = t("accounts.waitingLogin");
    } else if (state.xLoginError) {
      stateKey = "error";
      label = state.xLoginError;
    } else if (state.config.hasXSession) {
      stateKey = "ready";
      label = t("accounts.xReady");
    }
    status.classList.add("is-" + stateKey);
    setText(els.accountsXLoginStatusText, label);
  }

  async function handleXLogin() {
    if (state.xLoggingIn) {
      return;
    }
    state.xLoggingIn = true;
    state.xLoginError = null;
    updateConfigUi();
    updateConfigControls();

    try {
      const result = await invoke("start_x_login");
      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      state.xLoginError = null;
      showToast(t("toast.xLoginSuccess"), "success");
    } catch (error) {
      const message = normalizeError(error);
      const cancelled = /cancelad/i.test(message);
      state.xLoginError = cancelled
        ? t("accounts.loginCancelled")
        : t("accounts.loginError");
      showToast(message, cancelled ? "info" : "error");
    } finally {
      state.xLoggingIn = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handleXForget() {
    if (state.xForgetting || !state.config.hasXSession) {
      return;
    }
    state.xForgetting = true;
    state.xLoginError = null;
    updateConfigUi();
    updateConfigControls();

    try {
      const result = await invoke("clear_x_session");
      state.config = normalizeConfig(result);
      state.accountsXCookiesMessage = "";
      state.accountsXCookiesKey = null;
      state.accountsXCookiesParams = null;
      showToast(t("toast.xForgotten"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.xForgetting = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  function updateAccountsUi() {
    if (!els.accountsPixivStatus) {
      return;
    }
    const accountBusy =
      state.pixivLoggingIn ||
      state.pixivLoginSaving ||
      state.pixivBrowserOpening ||
      state.xLoggingIn ||
      state.xForgetting ||
      state.xManualSaving ||
      state.xImportingCookies;

    const pixivConnected = Boolean(state.config.hasPixivToken);
    setText(
      els.accountsPixivStatus,
      pixivConnected ? t("accounts.connected") : t("accounts.notConfigured")
    );
    setClass(els.accountsPixivStatus, "is-online", pixivConnected);
    setClass(els.accountsPixivStatus, "is-offline", !pixivConnected);
    if (els.accountsPixivDisconnectBtn) {
      els.accountsPixivDisconnectBtn.disabled = accountBusy;
      setHidden(els.accountsPixivDisconnectBtn, !pixivConnected);
    }
    if (els.accountsPixivBrowserBtn) {
      els.accountsPixivBrowserBtn.disabled = accountBusy;
      els.accountsPixivBrowserBtn.classList.toggle("is-busy", state.pixivBrowserOpening);
    }
    if (els.accountsPixivLoginBtn) {
      els.accountsPixivLoginBtn.disabled = accountBusy;
      els.accountsPixivLoginBtn.classList.toggle(
        "is-busy",
        state.pixivLoggingIn || state.pixivBrowserOpening
      );
      setText(
        els.accountsPixivLoginLabel,
        state.pixivLoggingIn ? t("accounts.signingIn") : t("accounts.integratedLogin")
      );
    }
    for (const control of [els.tokenInput, els.saveTokenBtn, els.forgetTokenBtn]) {
      if (control) {
        control.disabled = accountBusy;
      }
    }
    if (els.saveTokenBtn) {
      setText(
        els.saveTokenBtn,
        state.pixivLoginSaving ? t("accounts.saving") : t("accounts.saveToken")
      );
    }
    if (els.forgetTokenBtn) {
      setHidden(els.forgetTokenBtn, !pixivConnected);
    }

    const xConnected = Boolean(state.config.hasXSession);
    setText(
      els.accountsXStatus,
      xConnected ? t("accounts.connected") : t("accounts.notConfigured")
    );
    setClass(els.accountsXStatus, "is-online", xConnected);
    setClass(els.accountsXStatus, "is-offline", !xConnected);
    if (els.accountsXDisconnectBtn) {
      els.accountsXDisconnectBtn.disabled = accountBusy;
      setHidden(els.accountsXDisconnectBtn, !xConnected);
    }
    if (els.accountsXLoginBtn) {
      els.accountsXLoginBtn.disabled = accountBusy;
      els.accountsXLoginBtn.classList.toggle("is-busy", state.xLoggingIn);
      setText(
        els.accountsXLoginLabel,
        state.xLoggingIn
          ? t("accounts.waitingLogin")
          : xConnected
            ? t("accounts.xRenew")
            : t("accounts.xLogin")
      );
    }
    if (els.accountsXForgetBtn) {
      els.accountsXForgetBtn.disabled = accountBusy;
      setHidden(els.accountsXForgetBtn, !xConnected);
    }
    for (const control of [
      els.accountsXAuthToken,
      els.accountsXCt0,
      els.accountsXSaveCookiesBtn,
      els.accountsXImportCookiesBtn,
    ]) {
      if (control) {
        control.disabled = accountBusy;
      }
    }
    if (els.accountsXCookiesStatus) {
      els.accountsXCookiesStatus.classList.remove("is-error", "is-ready");
      let cookieStatus = state.accountsXCookiesKey
        ? t(state.accountsXCookiesKey, state.accountsXCookiesParams || {})
        : state.accountsXCookiesMessage || "";
      if (state.xImportingCookies) {
        cookieStatus = t("accounts.importingCookies");
      } else if (state.accountsXCookiesError && cookieStatus) {
        els.accountsXCookiesStatus.classList.add("is-error");
      } else if (cookieStatus) {
        els.accountsXCookiesStatus.classList.add("is-ready");
      }
      setText(els.accountsXCookiesStatus, cookieStatus);
    }

    const browser = state.config.youtubeCookiesBrowser || "";
    const browserNames = {
      edge: "Edge",
      chrome: "Chrome",
      firefox: "Firefox",
      brave: "Brave",
    };
    const browserName = hasOwn(browserNames, browser) ? browserNames[browser] : "";
    if (els.accountsYoutubeCookiesStatus) {
      setText(
        els.accountsYoutubeCookiesStatus,
        browserName
          ? t("accounts.youtubeBrowserActive", { browser: browserName })
          : t("accounts.noCookies")
      );
      setClass(els.accountsYoutubeCookiesStatus, "is-online", Boolean(browserName));
      setClass(els.accountsYoutubeCookiesStatus, "is-offline", !browserName);
    }
    if (els.accountsYoutubeBrowser) {
      els.accountsYoutubeBrowser.value = browser;
    }
    if (isAccountConfigModalOpen()) {
      updateAccountConfigModalTitle();
    }
    updateYtDlpUi();
  }

  async function handleAccountsXSaveCookies() {
    if (state.xManualSaving || state.xImportingCookies) {
      return;
    }
    const authToken = els.accountsXAuthToken ? els.accountsXAuthToken.value.trim() : "";
    const ct0 = els.accountsXCt0 ? els.accountsXCt0.value.trim() : "";
    if (!authToken || !ct0) {
      state.accountsXCookiesMessage = "";
      state.accountsXCookiesKey = "accounts.xCookiesRequired";
      state.accountsXCookiesParams = null;
      state.accountsXCookiesError = true;
      updateAccountsUi();
      updateConfigControls();
      return;
    }
    state.xManualSaving = true;
    state.accountsXCookiesMessage = "";
    state.accountsXCookiesKey = "accounts.savingCookies";
    state.accountsXCookiesParams = null;
    state.accountsXCookiesError = false;
    updateAccountsUi();
    updateConfigControls();
    try {
      const result = await invoke("save_x_session_manual", { authToken, ct0 });
      state.config = normalizeConfig(result);
      state.xLoginError = null;
      state.accountsXCookiesMessage = "";
      state.accountsXCookiesKey = "accounts.xCookiesSaved";
      state.accountsXCookiesParams = null;
      state.accountsXCookiesError = false;
      if (els.accountsXAuthToken) {
        els.accountsXAuthToken.value = "";
      }
      if (els.accountsXCt0) {
        els.accountsXCt0.value = "";
      }
      showToast(t("toast.xCookiesSaved"), "success");
    } catch (error) {
      state.accountsXCookiesMessage = "";
      state.accountsXCookiesKey = "toast.xCookiesSaveError";
      state.accountsXCookiesParams = null;
      state.accountsXCookiesError = true;
      showToast(normalizeError(error), "error");
    } finally {
      state.xManualSaving = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handleAccountsXImportCookies() {
    if (state.xManualSaving || state.xImportingCookies) {
      return;
    }
    const file =
      els.accountsXCookiesFile && els.accountsXCookiesFile.files
        ? els.accountsXCookiesFile.files[0]
        : null;
    if (!file) {
      return;
    }
    state.xImportingCookies = true;
    state.accountsXCookiesMessage = "";
    state.accountsXCookiesKey = "accounts.importingCookies";
    state.accountsXCookiesParams = null;
    state.accountsXCookiesError = false;
    updateAccountsUi();
    updateConfigControls();
    try {
      const content = await file.text();
      const result = await invoke("import_x_cookies_txt", { content });
      state.config = normalizeConfig(result);
      state.xLoginError = null;
      state.accountsXCookiesMessage = "";
      state.accountsXCookiesKey = "accounts.xCookiesImportedFrom";
      state.accountsXCookiesParams = { file: file.name || "cookies.txt" };
      state.accountsXCookiesError = false;
      showToast(t("toast.xCookiesImported"), "success");
    } catch (error) {
      state.accountsXCookiesMessage = normalizeError(error);
      state.accountsXCookiesKey = null;
      state.accountsXCookiesParams = null;
      state.accountsXCookiesError = true;
      showToast(normalizeError(error), "error");
    } finally {
      state.xImportingCookies = false;
      if (els.accountsXCookiesFile) {
        els.accountsXCookiesFile.value = "";
      }
      updateConfigUi();
      updateConfigControls();
    }
  }

  function updateYtDlpUi() {
    const versionText = !state.ytDlpVersionLoaded
      ? t("accounts.checkingYtDlp")
      : state.ytDlpVersion
        ? t("accounts.ytdlpVersion", { version: state.ytDlpVersion })
        : t("accounts.youtubeNotInstalled");
    if (els.configYtdlpVersion) {
      setText(els.configYtdlpVersion, versionText);
    }
    if (els.accountsYtdlpVersion) {
      setText(els.accountsYtdlpVersion, versionText);
    }
    if (els.accountsYtdlpStatus) {
      setText(
        els.accountsYtdlpStatus,
        !state.ytDlpVersionLoaded
          ? t("accounts.checkingYtDlp")
          : state.ytDlpVersion
            ? t("accounts.installed")
            : t("accounts.youtubeNotInstalled")
      );
      setClass(els.accountsYtdlpStatus, "is-online", Boolean(state.ytDlpVersion));
      setClass(els.accountsYtdlpStatus, "is-offline", !state.ytDlpVersion);
    }
    const updateLabel = state.updatingYtDlp
      ? t("accounts.updatingYtdlp")
      : t("accounts.updateYtdlp");
    for (const button of [els.updateYtdlpBtn, els.accountsYtdlpUpdateBtn]) {
      if (button) {
        button.disabled = state.updatingYtDlp;
        setText(button, updateLabel);
      }
    }
  }

  function updateFfmpegUi() {
    if (!els.configFfmpegStatus) {
      return;
    }
    const text = !state.ffmpegVersionLoaded
      ? t("accounts.checkingYtDlp")
      : state.ffmpegVersion
        ? t("settings.ffmpegVersion", { version: state.ffmpegVersion })
        : t("settings.ffmpegNotInstalled");
    setText(els.configFfmpegStatus, text);
  }

  async function refreshFfmpegStatus() {
    try {
      const version = await invoke("get_ffmpeg_status");
      state.ffmpegVersion =
        typeof version === "string" && version.trim() ? version.trim() : null;
    } catch (_error) {
      state.ffmpegVersion = null;
    }
    state.ffmpegVersionLoaded = true;
    updateFfmpegUi();
  }

  async function refreshYtDlpVersion() {
    try {
      const version = await invoke("get_yt_dlp_version");
      state.ytDlpVersion =
        typeof version === "string" && version.trim() ? version.trim() : null;
    } catch (_error) {
      state.ytDlpVersion = null;
    }
    state.ytDlpVersionLoaded = true;
    updateYtDlpUi();
  }

  async function handleUpdateYtDlp() {
    if (state.updatingYtDlp) {
      return;
    }
    state.updatingYtDlp = true;
    updateYtDlpUi();
    updateConfigControls();
    try {
      const version = await invoke("update_yt_dlp");
      state.ytDlpVersion =
        typeof version === "string" && version.trim() ? version.trim() : null;
      state.ytDlpVersionLoaded = true;
      showToast(
        state.ytDlpVersion
          ? t("toast.ytdlpUpdated", { version: state.ytDlpVersion })
          : t("toast.ytdlpUpdatedOk"),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.updatingYtDlp = false;
      state.ytDlpVersionLoaded = true;
      updateYtDlpUi();
      updateConfigControls();
    }
  }

  function syncPreferencesInputs() {
    if (!els.prefMaxConcurrent) {
      return;
    }
    els.prefMaxConcurrent.value = String(state.config.maxConcurrentDownloads);
    if (els.prefMaxConnections) {
      els.prefMaxConnections.value = String(state.config.maxConnectionsPerDownload || 4);
    }
    els.prefSpeedLimit.value = String(state.config.speedLimitKbps || 0);
    if (els.prefAutoExtract) {
      els.prefAutoExtract.checked = Boolean(state.config.autoExtract);
    }
    if (els.prefCreateExtractSubfolder) {
      els.prefCreateExtractSubfolder.checked = state.config.createExtractSubfolder !== false;
    }
    if (els.prefDeleteAfterExtract) {
      els.prefDeleteAfterExtract.checked = Boolean(state.config.deleteAfterExtract);
    }
    if (els.prefMaxExtractSize) {
      els.prefMaxExtractSize.value = String(state.config.maxExtractSizeGb || 16);
    }
    els.prefYoutubeQuality.value = state.config.defaultYoutubeQuality || "best";
    if (els.prefAudioFormat) {
      els.prefAudioFormat.value = state.config.audioFormat || "mp3";
    }
    if (els.prefAudioQuality) {
      els.prefAudioQuality.value = state.config.audioQuality || "best";
    }
    if (els.prefEmbedMetadata) {
      els.prefEmbedMetadata.checked = state.config.embedMetadata !== false;
    }
    if (els.prefEmbedThumbnail) {
      els.prefEmbedThumbnail.checked = state.config.embedThumbnail !== false;
    }
    els.prefOrganize.checked = Boolean(state.config.organizeByPlatform);
    els.prefMinimizeTray.checked = Boolean(state.config.minimizeToTray);
    els.prefNotifications.checked = Boolean(state.config.notificationsEnabled);
    if (els.prefAutoUpdates) {
      els.prefAutoUpdates.checked = state.config.autoCheckUpdates !== false;
    }
    els.prefClipboard.checked = Boolean(state.config.clipboardMonitor);
    if (els.prefStartWindows) {
      els.prefStartWindows.checked = Boolean(state.config.startWithWindows);
    }
    els.prefClipboardMode.value = state.config.clipboardAutoEnqueue ? "auto" : "confirm";
    if (els.prefLanguage) {
      els.prefLanguage.value = normalizeLanguageSetting(state.config.language);
    }
    if (els.youtubeQuality) {
      els.youtubeQuality.value = state.config.defaultYoutubeQuality || "best";
    }
    if (els.youtubeAudioFormat) {
      els.youtubeAudioFormat.value = state.config.audioFormat || "mp3";
    }
    if (els.youtubeAudioQuality) {
      els.youtubeAudioQuality.value = state.config.audioQuality || "best";
    }
    if (els.youtubeEmbedMetadata) {
      els.youtubeEmbedMetadata.checked = state.config.embedMetadata !== false;
    }
    if (els.youtubeEmbedThumbnail) {
      els.youtubeEmbedThumbnail.checked = state.config.embedThumbnail !== false;
    }
    updateAudioOptionsRow();
    syncRuntimeLimitControls();
    updateArchivePasswordsUi();
  }

  async function applyLanguageSetting(setting, persistRemote) {
    const normalized = normalizeLanguageSetting(setting);
    state.config.language = normalized;
    if (els.prefLanguage) {
      els.prefLanguage.value = normalized;
    }
    if (I18N) {
      try {
        await I18N.setLocale(normalized);
      } catch (_error) {
        // Si el diccionario no se puede cargar se conserva el idioma actual.
      }
    }
    document.documentElement.lang = activeLocale();
    if (persistRemote && invoke) {
      try {
        const result = await invoke("save_preferences", { language: normalized });
        if (result && typeof result === "object") {
          state.config = normalizeConfig(result);
          state.config.language = normalized;
          syncPreferencesInputs();
        }
      } catch (error) {
        showToast(normalizeError(error), "error");
      }
    }
    refreshDynamicTranslations();
  }

  async function handleLanguageChange() {
    if (!els.prefLanguage) {
      return;
    }
    const setting = normalizeLanguageSetting(els.prefLanguage.value);
    await applyLanguageSetting(setting, true);
    updateConfigUi();
    updateConfigControls();
  }

  function refreshDynamicTranslations() {
    if (!els.viewTitle) {
      return;
    }
    document.documentElement.lang = activeLocale();
    updateThemeLabel();
    showView(state.activeView);
    updateConfigUi();
    updateConfigControls();
    updateAboutUi();
    syncDownloadsSortControls();
    syncRuntimeLimitControls();
    updateArchivePasswordsUi();
    refreshExtractionUi();
    updateAddButton();
    updateLinkGrabberUi();
    updateModalContext();
    if (state.searchOpen) {
      renderSearchPanel();
    }
    updateLogMeta();
    if (state.detectedPlatform) {
      setPlatformBadge(state.detectedPlatform, "detected");
    } else if (els.urlInput && els.urlInput.value.trim()) {
      setPlatformBadge(null, "unsupported");
    } else {
      setPlatformBadge(null, "empty");
    }
    state.taskSignatures.clear();
    state.groupSignatures.clear();
    syncQueueView();
    applyVisibility();
    updateFilterCounts();
    updateQueueSummary();
    updateDashboard();
    updateDashboardRecent();
    updateLiveUpdateProgressUi();
    renderResolveProgressUi();
    if (
      window.MediaGlassPlayer &&
      typeof window.MediaGlassPlayer.refreshTranslations === "function"
    ) {
      window.MediaGlassPlayer.refreshTranslations();
    }
  }

  async function handleYoutubeBrowserChange() {
    const browser = els.accountsYoutubeBrowser.value || null;
    try {
      const result = await invoke("set_youtube_cookies_browser", { browser });
      state.config = normalizeConfig(result);
      updateConfigUi();
      showToast(t("toast.youtubeSaved"), "success");
    } catch (error) {
      els.accountsYoutubeBrowser.value = state.config.youtubeCookiesBrowser || "";
      showToast(normalizeError(error), "error");
    }
  }

  async function handlePixivBrowserLogin() {
    if (state.pixivBrowserOpening) {
      return;
    }
    state.pixivBrowserOpening = true;
    state.pixivLoginError = null;
    updateConfigUi();
    updateConfigControls();
    try {
      await invoke("open_pixiv_login_in_browser");
      showToast(t("toast.pixivBrowserOpened"), "info");
    } catch (error) {
      state.pixivLoginError = t("accounts.openBrowserError");
      showToast(normalizeError(error), "error");
    } finally {
      state.pixivBrowserOpening = false;
      updateConfigUi();
      updateConfigControls();
    }
  }

  function applyPublicConfigUpdate(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const previousLanguage = normalizeLanguageSetting(state.config.language);
    const previousDownloadDir = state.config.downloadDir;
    state.config = normalizeConfig(payload);
    if (state.config.language !== previousLanguage) {
      void applyLanguageSetting(state.config.language, false);
    }
    if (state.config.downloadDir !== previousDownloadDir) {
      invalidateLibraryForDownloadDirChange();
    }
    state.savedDownloadDir = state.config.downloadDir;
    if (els.folderInput) {
      els.folderInput.value = state.config.downloadDir;
    }
    updateConfigUi();
    syncPreferencesInputs();
    updateConfigControls();
    if (isModalOpen()) {
      updateModalContext();
    }
  }

  /* ---------------------------------------------------------------------
     Issue #6: extracción automática y gestor de contraseñas
     --------------------------------------------------------------------- */

  function updateArchivePasswordsUi() {
    const count = Number(state.config.archivePasswordsCount) || 0;
    if (els.archivePasswordsCount) {
      setText(els.archivePasswordsCount, t("settings.archivePasswordsCount", { count }));
    }
    if (els.addArchivePasswordBtn) {
      els.addArchivePasswordBtn.disabled = state.archivePasswordsBusy;
    }
    if (els.clearArchivePasswordsBtn) {
      els.clearArchivePasswordsBtn.disabled = state.archivePasswordsBusy || count === 0;
    }
  }

  async function handleAddArchivePassword() {
    if (state.archivePasswordsBusy) {
      return;
    }
    const input = els.prefArchivePasswordInput;
    const password = input ? input.value : "";
    if (!password) {
      showToast(t("settings.archivePasswordRequired"), "info");
      if (input) {
        input.focus();
      }
      return;
    }
    state.archivePasswordsBusy = true;
    updateArchivePasswordsUi();
    try {
      const result = await invoke("add_archive_password", { password });
      if (result && typeof result === "object") {
        state.config = normalizeConfig(result);
      } else {
        state.config = {
          ...state.config,
          archivePasswordsCount: (Number(state.config.archivePasswordsCount) || 0) + 1,
        };
      }
      if (input) {
        input.value = "";
      }
      syncPreferencesInputs();
      showToast(t("settings.archivePasswordSaved"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.archivePasswordsBusy = false;
      syncPreferencesInputs();
      updateConfigUi();
      updateConfigControls();
    }
  }

  async function handleClearArchivePasswords() {
    if (state.archivePasswordsBusy || (Number(state.config.archivePasswordsCount) || 0) === 0) {
      return;
    }
    state.archivePasswordsBusy = true;
    updateArchivePasswordsUi();
    try {
      const result = await invoke("clear_archive_passwords");
      if (result && typeof result === "object") {
        state.config = normalizeConfig(result);
      } else {
        state.config = { ...state.config, archivePasswordsCount: 0 };
      }
      if (els.prefArchivePasswordInput) {
        els.prefArchivePasswordInput.value = "";
      }
      syncPreferencesInputs();
      showToast(t("settings.archivePasswordsCleared"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.archivePasswordsBusy = false;
      syncPreferencesInputs();
      updateConfigUi();
      updateConfigControls();
    }
  }

  function isExtractPasswordModalOpen() {
    return Boolean(els.extractPasswordModal) && !els.extractPasswordModal.hidden;
  }

  function openExtractPasswordModal(taskId, fileName) {
    if (!els.extractPasswordModal || !taskId) {
      return;
    }
    state.extractPasswordTaskId = taskId;
    const task = state.taskIndex.get(taskId);
    const displayName =
      fileName || (task && typeof task.file_name === "string" ? task.file_name : "");
    setText(
      els.extractPasswordFile,
      t("downloads.extractPasswordFile", { name: displayName || "—" })
    );
    if (els.extractPasswordInput) {
      els.extractPasswordInput.value = "";
    }
    els.extractPasswordModal.hidden = false;
    window.requestAnimationFrame(() => {
      if (els.extractPasswordInput) {
        els.extractPasswordInput.focus();
        els.extractPasswordInput.select();
      }
    });
  }

  function closeExtractPasswordModal() {
    if (!els.extractPasswordModal) {
      return;
    }
    els.extractPasswordModal.hidden = true;
    state.extractPasswordTaskId = null;
    if (els.extractPasswordInput) {
      els.extractPasswordInput.value = "";
    }
  }

  function extractionStatusEntry(status) {
    if (!status || typeof status !== "object") {
      return null;
    }
    const stateKey = String(status.state || "").trim().toLowerCase();
    if (stateKey === "extracting") {
      const percent = Math.max(0, Math.min(100, Math.round(Number(status.percent) || 0)));
      return { state: "extracting", percent, outputDir: "", message: "" };
    }
    if (stateKey === "needs_password") {
      return { state: "needs_password", percent: 0, outputDir: "", message: "" };
    }
    if (stateKey === "extracted") {
      return {
        state: "extracted",
        percent: 100,
        outputDir: String(status.output_dir || status.outputDir || ""),
        message: "",
      };
    }
    if (stateKey === "error") {
      return {
        state: "error",
        percent: 0,
        outputDir: "",
        message: String(status.message || ""),
      };
    }
    return null;
  }

  function applyExtractionStatus(taskId, fileName, status) {
    const entry = extractionStatusEntry(status);
    if (!entry || !taskId) {
      return;
    }
    const task = state.taskIndex.get(taskId);
    entry.fileName =
      fileName || (task && typeof task.file_name === "string" ? task.file_name : "");
    state.extractionStatus.set(taskId, entry);
    refreshExtractionUi();
  }

  function handleExtractionProgressEvent(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const taskId = String(payload.task_id || payload.taskId || "").trim();
    if (!taskId) {
      return;
    }
    const fileName = String(payload.file_name || payload.fileName || "");
    applyExtractionStatus(taskId, fileName, payload.status);
    const entry = state.extractionStatus.get(taskId);
    if (entry && entry.state === "needs_password" && !isExtractPasswordModalOpen()) {
      openExtractPasswordModal(taskId, fileName);
    }
  }

  function isArchiveFileName(name) {
    const lower = String(name || "")
      .trim()
      .toLowerCase();
    if (!lower) {
      return false;
    }
    if (lower.endsWith(".zip") || lower.endsWith(".rar") || lower.endsWith(".7z")) {
      return true;
    }
    if (/\.(zip|7z)\.\d{3,}$/.test(lower)) {
      return true;
    }
    if (/\.part\d+\.rar$/.test(lower)) {
      return true;
    }
    if (/\.r\d{2,}$/.test(lower)) {
      return true;
    }
    if (/\.z\d{2,}$/.test(lower)) {
      return true;
    }
    return false;
  }

  function isArchiveTask(task) {
    if (!task) {
      return false;
    }
    return isArchiveFileName(task.file_name) || isArchiveFileName(task.dest_path);
  }

  function taskExtractionBadgeInfo(task) {
    if (!task) {
      return null;
    }
    const entry = state.extractionStatus.get(task.id);
    if (!entry) {
      return null;
    }
    if (entry.state === "extracting") {
      return {
        text: t("downloads.extractionExtracting", { percent: entry.percent }),
        className: "is-extracting",
        title: t("downloads.extractionExtracting", { percent: entry.percent }),
      };
    }
    if (entry.state === "needs_password") {
      return {
        text: t("downloads.extractionNeedsPassword"),
        className: "is-needs-password",
        title: t("downloads.extractNeedsPassword"),
      };
    }
    if (entry.state === "extracted") {
      return {
        text: t("downloads.extractionExtracted"),
        className: "is-extracted",
        title: entry.outputDir || "",
      };
    }
    if (entry.state === "error") {
      return {
        text: t("downloads.extractionError"),
        className: "is-error",
        title: entry.message || t("downloads.extractionError"),
      };
    }
    return null;
  }

  function groupExtractionBadgeInfo(group) {
    if (!group || !Array.isArray(group.tasks)) {
      return null;
    }
    const entries = group.tasks
      .map((task) => state.extractionStatus.get(task.id))
      .filter(Boolean);
    if (entries.length === 0) {
      return null;
    }
    const extracting = entries
      .filter((entry) => entry.state === "extracting")
      .sort((left, right) => right.percent - left.percent)[0];
    if (extracting) {
      return {
        text: t("downloads.extractionExtracting", { percent: extracting.percent }),
        className: "is-extracting",
        title: "",
      };
    }
    if (entries.some((entry) => entry.state === "needs_password")) {
      return {
        text: t("downloads.extractionNeedsPassword"),
        className: "is-needs-password",
        title: t("downloads.extractNeedsPassword"),
      };
    }
    const errorEntry = entries.find((entry) => entry.state === "error");
    if (errorEntry) {
      return {
        text: t("downloads.extractionError"),
        className: "is-error",
        title: errorEntry.message || "",
      };
    }
    const extracted = entries.find((entry) => entry.state === "extracted");
    if (extracted) {
      return {
        text: t("downloads.extractionExtracted"),
        className: "is-extracted",
        title: extracted.outputDir || "",
      };
    }
    return null;
  }

  function applyTaskExtractionUi(task) {
    if (!task) {
      return;
    }
    const refs = state.taskElements.get(task.id);
    if (!refs) {
      return;
    }
    if (refs.extractionBadge) {
      const info = taskExtractionBadgeInfo(task);
      if (!info) {
        setHidden(refs.extractionBadge, true);
        setText(refs.extractionBadge, "");
        refs.extractionBadge.className = "extraction-badge task-extraction-badge";
        removeAttr(refs.extractionBadge, "title");
      } else {
        refs.extractionBadge.className =
          "extraction-badge task-extraction-badge " + info.className;
        setText(refs.extractionBadge, info.text);
        if (info.title) {
          setAttr(refs.extractionBadge, "title", info.title);
        } else {
          removeAttr(refs.extractionBadge, "title");
        }
        setHidden(refs.extractionBadge, false);
      }
    }
    if (refs.extractBtn) {
      const completed = statusInfo(task.status).key === "completed";
      const show = completed && isArchiveTask(task);
      setHidden(refs.extractBtn, !show);
      if (show) {
        const entry = state.extractionStatus.get(task.id);
        refs.extractBtn.disabled =
          state.extractionActionBusy.has(task.id) ||
          (entry && entry.state === "extracting");
        setAttr(refs.extractBtn, "title", t("downloads.extractNowTitle"));
        setAttr(refs.extractBtn, "aria-label", t("downloads.extractNowAria"));
      } else {
        refs.extractBtn.disabled = false;
      }
    }
  }

  function refreshExtractionUi() {
    for (const taskId of state.taskElements.keys()) {
      const task = state.taskIndex.get(taskId);
      if (task) {
        applyTaskExtractionUi(task);
      }
    }
    for (const groupId of state.groupElements.keys()) {
      updateGroupCard(groupId);
    }
  }

  function handleExtractCommandResult(taskId, fileName, result) {
    const entry = extractionStatusEntry(result);
    if (!entry) {
      return;
    }
    applyExtractionStatus(taskId, fileName, result);
    if (entry.state === "needs_password") {
      openExtractPasswordModal(taskId, fileName);
    } else if (entry.state === "extracted") {
      if (state.extractPasswordTaskId === taskId) {
        closeExtractPasswordModal();
      }
      showToast(t("downloads.extractCompleted"), "success");
    } else if (entry.state === "error") {
      showToast(entry.message || t("downloads.extractionError"), "error");
    }
  }

  async function handleExtractTaskNow(taskId) {
    if (!taskId || state.extractionActionBusy.has(taskId)) {
      return;
    }
    const task = state.taskIndex.get(taskId);
    const fileName = task && typeof task.file_name === "string" ? task.file_name : "";
    state.extractionActionBusy.add(taskId);
    applyExtractionStatus(taskId, fileName, { state: "extracting", percent: 0 });
    try {
      const result = await invoke("extract_archive_now", { taskId, password: null });
      handleExtractCommandResult(taskId, fileName, result);
    } catch (error) {
      const message = normalizeError(error);
      showToast(message, "error");
    } finally {
      state.extractionActionBusy.delete(taskId);
      refreshExtractionUi();
    }
  }

  async function handleExtractPasswordConfirm() {
    if (!state.extractPasswordTaskId) {
      return;
    }
    const taskId = state.extractPasswordTaskId;
    const task = state.taskIndex.get(taskId);
    const fileName =
      (task && typeof task.file_name === "string" && task.file_name) ||
      (state.extractionStatus.get(taskId) || {}).fileName ||
      "";
    const input = els.extractPasswordInput;
    const password = input ? input.value : "";
    if (!password) {
      showToast(t("settings.archivePasswordRequired"), "info");
      if (input) {
        input.focus();
      }
      return;
    }
    if (els.extractPasswordConfirm) {
      els.extractPasswordConfirm.disabled = true;
    }
    state.extractionActionBusy.add(taskId);
    try {
      const result = await invoke("retry_extract_with_password", { taskId, password });
      const entry = extractionStatusEntry(result);
      if (entry) {
        applyExtractionStatus(taskId, fileName, result);
      }
      if (entry && entry.state === "extracted") {
        closeExtractPasswordModal();
        showToast(t("downloads.extractCompleted"), "success");
      } else if (entry && entry.state === "needs_password") {
        showToast(t("downloads.extractNeedsPassword"), "info");
        if (input) {
          input.value = "";
          input.focus();
        }
      } else if (entry && entry.state === "error") {
        showToast(entry.message || t("downloads.extractionError"), "error");
      }
    } catch (error) {
      showToast(normalizeError(error), "error");
    } finally {
      state.extractionActionBusy.delete(taskId);
      if (els.extractPasswordConfirm) {
        els.extractPasswordConfirm.disabled = false;
      }
      refreshExtractionUi();
    }
  }

  /* ---------------------------------------------------------------------
     Issue #24 + #55: Biblioteca persistente escaneada desde download_dir
     --------------------------------------------------------------------- */

  function normalizeLibraryItem(raw) {
    if (!raw || typeof raw !== "object") {
      return null;
    }
    const type = String(raw.mediaType || raw.media_type || "").toLowerCase();
    if (type !== "audio" && type !== "video" && type !== "image") {
      return null;
    }
    const relativePath = String(raw.relativePath || raw.relative_path || "")
      .replace(/\\/g, "/")
      .trim();
    if (
      !relativePath ||
      relativePath.startsWith("/") ||
      relativePath.split("/").some((part) => part === ".." || part === "")
    ) {
      return null;
    }
    const fileName = String(
      raw.fileName || raw.file_name || relativePath.split("/").pop() || ""
    );
    const title = String(raw.title || fileName.replace(/\.[^.]+$/, "") || fileName || relativePath);
    const folderName = String(raw.folderName || raw.folder_name || "");
    const extension = String(raw.extension || "").toLowerCase();
    const sizeBytes = Number(raw.sizeBytes ?? raw.size_bytes) || 0;
    const modifiedAt = Number(raw.modifiedAt ?? raw.modified_at) || 0;
    const provider = typeof raw.provider === "string" ? raw.provider.trim() : "";
    const rawThumbnail = raw.thumbnailUrl || raw.thumbnail_url;
    const thumbnailUrl =
      typeof rawThumbnail === "string" && /^https:\/\//i.test(rawThumbnail.trim())
        ? rawThumbnail.trim()
        : "";
    return {
      id: String(raw.id || relativePath),
      title,
      fileName,
      relativePath,
      folderName,
      extension,
      type,
      sizeBytes,
      modifiedAt,
      provider,
      thumbnailUrl,
    };
  }

  function librarySearchTerms() {
    const query = normalizeSearchText(state.librarySearchQuery);
    return query ? query.split(/\s+/).filter(Boolean) : [];
  }

  function libraryQueueKey(item) {
    return "library:" + item.relativePath;
  }

  function buildLibraryTaskMaps() {
    const byRelative = new Map();
    const byFileName = new Map();
    const baseDir = String(state.config.downloadDir || "")
      .replace(/\\/g, "/")
      .replace(/\/+$/, "")
      .toLowerCase();
    for (const task of state.tasks) {
      if (statusInfo(task.status).key !== "completed") {
        continue;
      }
      const type = classifyTaskMediaType(task);
      if (type !== "audio" && type !== "video" && type !== "image") {
        continue;
      }
      const rawPath = String(taskOpenablePath(task) || task.dest_path || "").replace(/\\/g, "/");
      if (baseDir && rawPath.toLowerCase().startsWith(baseDir + "/")) {
        byRelative.set(rawPath.slice(baseDir.length + 1).toLowerCase(), task);
      }
      const fileName = String(task.file_name || rawPath.split("/").pop() || "").toLowerCase();
      if (fileName && !byFileName.has(fileName)) {
        byFileName.set(fileName, task);
      }
    }
    return { byRelative, byFileName };
  }

  function libraryMediaEntries() {
    const taskMaps = buildLibraryTaskMaps();
    const entries = [];
    for (const item of state.libraryItems) {
      if (item.type !== "audio" && item.type !== "video" && item.type !== "image") {
        continue;
      }
      const task =
        taskMaps.byRelative.get(item.relativePath.toLowerCase()) ||
        taskMaps.byFileName.get(item.fileName.toLowerCase()) ||
        null;
      const taskThumbnail =
        task &&
        typeof task.thumbnail_url === "string" &&
        /^https:\/\//i.test(task.thumbnail_url.trim())
          ? task.thumbnail_url.trim()
          : "";
      const persistentThumbnail =
        typeof item.thumbnailUrl === "string" && /^https:\/\//i.test(item.thumbnailUrl.trim())
          ? item.thumbnailUrl.trim()
          : "";
      const persistentProvider =
        typeof item.provider === "string" && item.provider.trim() ? item.provider.trim() : "";
      entries.push({
        item,
        type: item.type,
        task,
        provider:
          persistentProvider ||
          (task && typeof task.provider === "string" && task.provider.trim()
            ? task.provider.trim()
            : ""),
        thumbnailUrl: persistentThumbnail || taskThumbnail,
      });
    }
    return entries;
  }

  function libraryEntryMatchesSearch(entry, terms) {
    if (!terms || terms.length === 0) {
      return true;
    }
    const item = entry.item;
    const haystack = normalizeSearchText(
      [item.title, item.fileName, item.relativePath, item.folderName, entry.provider]
        .filter((value) => typeof value === "string" && value)
        .join(" ")
    );
    return terms.every((term) => haystack.includes(term));
  }

  function buildLibraryPlaylists(audioEntries) {
    const groups = new Map();
    for (const entry of audioEntries) {
      const folderKey = entry.item.folderName || "__root__";
      let bucket = groups.get(folderKey);
      if (!bucket) {
        bucket = {
          groupId: "folder:" + folderKey,
          folderName: entry.item.folderName || "",
          title: entry.item.folderName || t("library.playlistFallbackTitle"),
          items: [],
        };
        groups.set(folderKey, bucket);
      }
      bucket.items.push(entry);
    }
    const playlists = [];
    for (const bucket of groups.values()) {
      if (bucket.items.length >= 2) {
        playlists.push(bucket);
      }
    }
    return playlists;
  }

  function playlistMatchesSearch(playlist, terms) {
    if (!terms || terms.length === 0) {
      return true;
    }
    const title = normalizeSearchText(playlist.title || "");
    if (terms.every((term) => title.includes(term))) {
      return true;
    }
    return playlist.items.some((entry) => libraryEntryMatchesSearch(entry, terms));
  }

  function libraryTypeLabel(type) {
    if (type === "audio") {
      return t("library.typeAudio");
    }
    if (type === "video") {
      return t("library.typeVideo");
    }
    if (type === "image") {
      return t("library.typeImage");
    }
    return t("library.typeOther");
  }

  function makeLibraryThumb(entry, fallbackGlyph) {
    const wrapper = makeElement("div", "library-thumb");
    const image = makeElement("img", "item-thumb library-thumb-img");
    image.alt = "";
    image.loading = "lazy";
    image.decoding = "async";
    image.hidden = true;
    const fallback = makeElement("span", "library-thumb-fallback", fallbackGlyph);
    fallback.setAttribute("aria-hidden", "true");
    wrapper.appendChild(image);
    wrapper.appendChild(fallback);
    const type = entry.type;
    const item = entry.item;
    const isLocalImage = type === "image" && item && item.relativePath;
    if (isLocalImage) {
      image.dataset.localLibraryPath = item.relativePath;
    }
    const remoteUrl =
      typeof entry.thumbnailUrl === "string" && /^https:\/\//i.test(entry.thumbnailUrl.trim())
        ? entry.thumbnailUrl.trim()
        : "";
    if (remoteUrl) {
      applyThumbnail(image, remoteUrl);
    } else if (isLocalImage) {
      Promise.resolve().then(() => {
        if (image.isConnected) {
          scheduleLocalThumbnailLoad(image);
        }
      });
    }
    return wrapper;
  }

  function libraryPlayer() {
    const player = window.MediaGlassPlayer;
    if (!player || typeof player.openTask !== "function") {
      return null;
    }
    return player;
  }

  function openLibraryAudioTask(item) {
    const player = libraryPlayer();
    if (!player) {
      return;
    }
    const queueKeys = libraryMediaEntries()
      .filter((entry) => entry.type === "audio")
      .map((entry) => libraryQueueKey(entry.item));
    const key = libraryQueueKey(item);
    if (!queueKeys.includes(key)) {
      queueKeys.unshift(key);
    }
    player.openTask(key, { queue: queueKeys, shuffle: false });
  }

  function openLibraryMediaTask(item, type) {
    const player = libraryPlayer();
    if (!player) {
      return;
    }
    if (type === "audio") {
      openLibraryAudioTask(item);
    } else {
      player.openTask(libraryQueueKey(item));
    }
  }

  function openLibraryAudioQueue(keys, shuffle) {
    const player = libraryPlayer();
    const queueKeys = Array.isArray(keys)
      ? keys.filter((key) => typeof key === "string" && key)
      : [];
    if (!player || queueKeys.length === 0) {
      return;
    }
    const firstKey = shuffle
      ? queueKeys[Math.floor(Math.random() * queueKeys.length)]
      : queueKeys[0];
    player.openTask(firstKey, { queue: queueKeys, shuffle: Boolean(shuffle) });
  }

  function playLibraryAudioQueue(shuffle) {
    const terms = librarySearchTerms();
    const keys = libraryMediaEntries()
      .filter((entry) => entry.type === "audio" && libraryEntryMatchesSearch(entry, terms))
      .map((entry) => libraryQueueKey(entry.item));
    openLibraryAudioQueue(keys, shuffle);
  }

  async function handleOpenLibraryFile(relativePath) {
    if (!relativePath) {
      return;
    }
    try {
      await invoke("open_library_item_file", { relativePath });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function openLibraryItemFolder(item) {
    if (!item || !item.relativePath) {
      return;
    }
    try {
      await invoke("open_library_item_folder", { relativePath: item.relativePath });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  function createLibraryMediaCard(entry) {
    const { item, type } = entry;
    const card = makeElement(
      "article",
      "library-card library-media-card library-media-" + type
    );
    card.dataset.libraryCard = "media";
    card.dataset.libraryId = item.id;
    card.dataset.relativePath = item.relativePath;
    card.dataset.mediaType = type;
    if (entry.task && entry.task.id) {
      card.dataset.taskId = entry.task.id;
    }
    const glyph = type === "audio" ? "♪" : type === "video" ? "▶" : "▣";
    card.appendChild(makeLibraryThumb(entry, glyph));
    const body = makeElement("div", "library-card-body");
    const titleText = item.title || item.fileName || item.relativePath;
    const title = makeElement("p", "library-card-title", titleText);
    title.title = titleText;
    body.appendChild(title);
    const metaParts = [];
    if (entry.provider) {
      metaParts.push(entry.provider);
    }
    metaParts.push(libraryTypeLabel(type));
    if (item.fileName && item.fileName !== titleText) {
      metaParts.push(item.fileName);
    }
    const dedupedMeta = [];
    for (const part of metaParts) {
      if (part && !dedupedMeta.includes(part)) {
        dedupedMeta.push(part);
      }
    }
    body.appendChild(makeElement("p", "library-card-meta", dedupedMeta.join(" · ")));
    const actions = makeElement("div", "library-card-actions");
    const actionButton = makeElement(
      "button",
      "btn btn-glass btn-tiny library-card-action-btn",
      type === "audio" ? t("library.play") : t("library.preview")
    );
    actionButton.type = "button";
    actionButton.dataset.libraryAction = type === "audio" ? "play" : "preview";
    actionButton.setAttribute(
      "aria-label",
      type === "audio"
        ? t("library.playAria", { name: titleText })
        : t("library.previewAria", { name: titleText })
    );
    actionButton.addEventListener("click", (event) => {
      event.stopPropagation();
      openLibraryMediaTask(item, type);
    });
    actions.appendChild(actionButton);
    const folderButton = makeElement(
      "button",
      "btn btn-ghost btn-tiny library-card-folder-btn",
      t("library.openFolder")
    );
    folderButton.type = "button";
    folderButton.dataset.libraryAction = "open-folder";
    folderButton.setAttribute(
      "aria-label",
      t("library.openFolderAria", { name: titleText })
    );
    folderButton.addEventListener("click", (event) => {
      event.stopPropagation();
      void openLibraryItemFolder(item);
    });
    actions.appendChild(folderButton);
    body.appendChild(actions);
    card.appendChild(body);
    return card;
  }

  function createLibraryPlaylistCard(playlist) {
    const entries = playlist.items;
    const keys = entries.map((entry) => libraryQueueKey(entry.item));
    const cover = entries.find((entry) => entry.thumbnailUrl) || entries[0];
    const card = makeElement("article", "library-card library-playlist-card");
    card.dataset.libraryCard = "playlist";
    card.dataset.groupId = playlist.groupId;
    card.dataset.folderName = playlist.folderName || "";
    card.appendChild(makeLibraryThumb(cover, "♫"));
    const body = makeElement("div", "library-card-body");
    const title = makeElement(
      "p",
      "library-card-title",
      playlist.title || t("library.playlistFallbackTitle")
    );
    title.title = title.textContent;
    body.appendChild(title);
    body.appendChild(
      makeElement(
        "p",
        "library-card-meta",
        t("library.playlistTrackCount", { count: entries.length })
      )
    );
    const actions = makeElement("div", "library-card-actions");
    const playAll = makeElement(
      "button",
      "btn btn-primary btn-tiny library-playlist-play-all",
      t("library.playAll")
    );
    playAll.type = "button";
    playAll.dataset.libraryAction = "playlist-play-all";
    playAll.setAttribute("aria-label", t("library.playAllAria", { title: playlist.title }));
    playAll.addEventListener("click", (event) => {
      event.stopPropagation();
      openLibraryAudioQueue(keys, false);
    });
    const shuffle = makeElement(
      "button",
      "btn btn-glass btn-tiny library-playlist-shuffle",
      t("library.shuffle")
    );
    shuffle.type = "button";
    shuffle.dataset.libraryAction = "playlist-shuffle";
    shuffle.setAttribute("aria-label", t("library.shuffleAria", { title: playlist.title }));
    shuffle.addEventListener("click", (event) => {
      event.stopPropagation();
      openLibraryAudioQueue(keys, true);
    });
    actions.appendChild(playAll);
    actions.appendChild(shuffle);
    const folderButton = makeElement(
      "button",
      "btn btn-ghost btn-tiny library-playlist-folder-btn",
      t("library.openFolder")
    );
    folderButton.type = "button";
    folderButton.dataset.libraryAction = "playlist-open-folder";
    folderButton.setAttribute(
      "aria-label",
      t("library.openFolderAria", { name: playlist.title })
    );
    folderButton.addEventListener("click", (event) => {
      event.stopPropagation();
      if (entries[0]) {
        void openLibraryItemFolder(entries[0].item);
      }
    });
    actions.appendChild(folderButton);
    body.appendChild(actions);
    card.appendChild(body);
    return card;
  }

  function isCompletedLibraryTask(task) {
    if (!task) {
      return false;
    }
    const type = classifyTaskMediaType(task);
    if (type !== "audio" && type !== "video" && type !== "image") {
      return false;
    }
    return statusInfo(task.status).key === "completed";
  }

  function markLibraryDataChanged() {
    state.libraryRevision = (state.libraryRevision || 0) + 1;
  }

  function libraryRenderKey() {
    return [
      activeLocale(),
      state.libraryTab,
      state.libraryRevision || 0,
      state.librarySearchQuery,
      state.libraryPage,
      state.libraryLoaded ? "1" : "0",
    ].join("|");
  }

  function updateLibraryRefreshUi() {
    if (!els.libraryRefreshBtn) {
      return;
    }
    const busy = Boolean(state.libraryScanning);
    els.libraryRefreshBtn.disabled = busy;
    els.libraryRefreshBtn.classList.toggle("is-busy", busy);
    setText(
      els.libraryRefreshLabel || els.libraryRefreshBtn,
      busy ? t("library.refreshing") : t("library.refresh")
    );
    els.libraryRefreshBtn.setAttribute("title", t("library.refreshTitle"));
    els.libraryRefreshBtn.setAttribute("aria-label", t("library.refreshAria"));
  }

  function refreshLibraryIfChanged() {
    if (state.activeView !== "library" || !els.libraryContent) {
      return;
    }
    if (state.libraryRenderedKey === libraryRenderKey()) {
      return;
    }
    renderLibrary();
  }

  function handleLibraryCompletionChanged() {
    state.libraryDirty = true;
    if (state.activeView === "library" && !state.libraryScanning) {
      void scanLibraryFolder();
    }
  }

  function invalidateLibraryForDownloadDirChange() {
    state.libraryScanRequestId = (state.libraryScanRequestId || 0) + 1;
    state.libraryItems = [];
    state.libraryLoaded = false;
    state.libraryDirty = true;
    state.libraryScanning = false;
    state.libraryPage = 0;
    markLibraryDataChanged();
    updateLibraryRefreshUi();
    if (state.activeView === "library") {
      void scanLibraryFolder();
    }
  }

  async function scanLibraryFolder() {
    if (typeof invoke !== "function") {
      return;
    }
    if (state.libraryScanning) {
      state.libraryDirty = true;
      return;
    }
    const requestId = (state.libraryScanRequestId || 0) + 1;
    state.libraryScanRequestId = requestId;
    state.libraryScanning = true;
    state.libraryDirty = false;
    updateLibraryRefreshUi();
    try {
      const rawItems = await invoke("scan_library_folder");
      if (requestId !== state.libraryScanRequestId) {
        return;
      }
      const items = Array.isArray(rawItems)
        ? rawItems.map(normalizeLibraryItem).filter(Boolean)
        : [];
      state.libraryItems = items;
      state.libraryLoaded = true;
      markLibraryDataChanged();
      if (state.activeView === "library") {
        renderLibrary();
      }
    } catch (error) {
      if (requestId !== state.libraryScanRequestId) {
        return;
      }
      state.libraryLoaded = true;
      appendLog({
        level: "warn",
        message: t("library.scanFailedLog", { error: normalizeError(error) }),
        timestamp: Date.now(),
      });
      markLibraryDataChanged();
      if (state.activeView === "library") {
        renderLibrary();
      }
    } finally {
      if (requestId === state.libraryScanRequestId) {
        state.libraryScanning = false;
        updateLibraryRefreshUi();
        if (state.libraryDirty && state.activeView === "library") {
          state.libraryDirty = false;
          void scanLibraryFolder();
        }
      }
    }
  }

  function ensureLibraryLoaded(force) {
    if (force) {
      state.libraryDirty = true;
    }
    updateLibraryRefreshUi();
    if (state.libraryScanning) {
      if (state.libraryDirty && !state.libraryItems.length) {
        renderLibrary();
      }
      return;
    }
    if (!state.libraryLoaded || state.libraryDirty) {
      void scanLibraryFolder();
      if (!state.libraryLoaded) {
        renderLibrary();
      }
      return;
    }
    renderLibrary();
  }

  function handleLibraryRefresh() {
    state.libraryDirty = true;
    if (state.libraryScanning) {
      updateLibraryRefreshUi();
      return;
    }
    void scanLibraryFolder();
  }

  function syncLibraryTabs() {
    const current = LIBRARY_TABS.includes(state.libraryTab) ? state.libraryTab : "all";
    state.libraryTab = current;
    for (const tab of document.querySelectorAll(".library-tab")) {
      const active = tab.dataset.libraryTab === current;
      tab.classList.toggle("is-active", active);
      tab.setAttribute("aria-selected", active ? "true" : "false");
    }
  }

  function setLibraryTab(tab) {
    const next = LIBRARY_TABS.includes(tab) ? tab : "all";
    state.libraryTab = next;
    state.libraryPage = 0;
    renderLibrary();
  }

  function handleLibrarySearchInput() {
    state.librarySearchQuery = els.librarySearchInput ? els.librarySearchInput.value : "";
    state.libraryPage = 0;
    if (els.librarySearchClear) {
      els.librarySearchClear.hidden = state.librarySearchQuery.length === 0;
    }
    renderLibrary();
  }

  function handleLibrarySearchClear() {
    if (els.librarySearchInput) {
      els.librarySearchInput.value = "";
      els.librarySearchInput.focus();
    }
    handleLibrarySearchInput();
  }

  function changeLibraryPage(delta) {
    const pageCount = Math.max(1, state.libraryPageCount || 1);
    const next = Math.max(0, Math.min(pageCount - 1, state.libraryPage + delta));
    if (next === state.libraryPage) {
      return;
    }
    state.libraryPage = next;
    renderLibrary();
    if (els.mainBody) {
      els.mainBody.scrollTop = 0;
    }
  }

  function teardownLibraryView() {
    if (els.libraryContent) {
      releaseThumbnailsIn(els.libraryContent);
      els.libraryContent.replaceChildren();
    }
    state.libraryRenderedKey = "";
  }

  function renderLibrary() {
    if (!els.libraryContent) {
      return;
    }
    const requestedKey = libraryRenderKey();
    if (state.libraryRenderedKey === requestedKey) {
      return;
    }
    syncLibraryTabs();
    updateLibraryRefreshUi();
    releaseThumbnailsIn(els.libraryContent);
    els.libraryContent.replaceChildren();
    if (els.librarySearchClear) {
      els.librarySearchClear.hidden = state.librarySearchQuery.length === 0;
    }
    const terms = librarySearchTerms();
    const allEntries = libraryMediaEntries();
    const noMedia = allEntries.length === 0;
    const allAudio = allEntries.filter((entry) => entry.type === "audio");
    const allPlaylists = buildLibraryPlaylists(allAudio);
    const audioEntries = allAudio.filter((entry) =>
      libraryEntryMatchesSearch(entry, terms)
    );
    const videoEntries = allEntries.filter(
      (entry) => entry.type === "video" && libraryEntryMatchesSearch(entry, terms)
    );
    const imageEntries = allEntries.filter(
      (entry) => entry.type === "image" && libraryEntryMatchesSearch(entry, terms)
    );
    const filteredPlaylists = allPlaylists.filter((playlist) =>
      playlistMatchesSearch(playlist, terms)
    );
    const tab = state.libraryTab;
    const items = [];
    if (tab === "all" || tab === "playlists") {
      for (const playlist of filteredPlaylists) {
        items.push({ kind: "playlist", playlist });
      }
    }
    if (tab === "all" || tab === "audio") {
      for (const entry of audioEntries) {
        items.push({ kind: "media", entry });
      }
    }
    if (tab === "all" || tab === "video") {
      for (const entry of videoEntries) {
        items.push({ kind: "media", entry });
      }
    }
    if (tab === "all" || tab === "images") {
      for (const entry of imageEntries) {
        items.push({ kind: "media", entry });
      }
    }

    const showAudioHeader = (tab === "all" || tab === "audio") && audioEntries.length > 0;
    if (els.libraryAudioHeader) {
      setHidden(els.libraryAudioHeader, !showAudioHeader);
    }
    if (showAudioHeader) {
      setText(
        els.libraryAudioTitle,
        t("library.audioHeaderCount", { count: audioEntries.length })
      );
      if (els.libraryPlayAllBtn) {
        els.libraryPlayAllBtn.disabled = audioEntries.length === 0;
      }
      if (els.libraryShuffleAllBtn) {
        els.libraryShuffleAllBtn.disabled = audioEntries.length === 0;
      }
    }
    state.libraryAudioIds = audioEntries.map((entry) => libraryQueueKey(entry.item));

    const totalItems = items.length;
    const pageCount = Math.max(1, Math.ceil(totalItems / LIBRARY_PAGE_SIZE));
    state.libraryPageCount = pageCount;
    state.libraryPage = Math.max(0, Math.min(state.libraryPage, pageCount - 1));
    const showEmpty = totalItems === 0;
    if (els.libraryEmpty) {
      setHidden(els.libraryEmpty, !showEmpty);
      if (showEmpty) {
        if (state.libraryScanning && !state.libraryLoaded) {
          setText(els.libraryEmptyTitle, t("library.scanningTitle"));
          setText(els.libraryEmptyText, t("library.scanningText"));
        } else if (noMedia) {
          setText(els.libraryEmptyTitle, t("library.emptyTitle"));
          setText(els.libraryEmptyText, t("library.emptyText"));
        } else if (tab === "playlists") {
          setText(els.libraryEmptyTitle, t("library.emptyPlaylistsTitle"));
          setText(els.libraryEmptyText, t("library.emptyPlaylistsText"));
        } else {
          const query = state.librarySearchQuery.trim();
          setText(els.libraryEmptyTitle, t("library.emptyFilteredTitle"));
          setText(
            els.libraryEmptyText,
            query
              ? t("library.emptyFilteredSearchText", { query })
              : t("library.emptyFilteredText")
          );
        }
      }
    }
    setHidden(els.libraryContent, showEmpty);
    if (!showEmpty) {
      const pageStart = state.libraryPage * LIBRARY_PAGE_SIZE;
      const pageItems = items.slice(pageStart, pageStart + LIBRARY_PAGE_SIZE);
      const fragment = document.createDocumentFragment();
      for (const item of pageItems) {
        if (item.kind === "playlist") {
          fragment.appendChild(createLibraryPlaylistCard(item.playlist));
        } else {
          fragment.appendChild(createLibraryMediaCard(item.entry));
        }
      }
      els.libraryContent.appendChild(fragment);
    }
    state.libraryRenderedKey = libraryRenderKey();
    if (els.libraryPagination) {
      const showPagination = totalItems > LIBRARY_PAGE_SIZE;
      setHidden(els.libraryPagination, !showPagination);
      if (showPagination) {
        const pageStart = state.libraryPage * LIBRARY_PAGE_SIZE;
        const pageEnd = Math.min(totalItems, pageStart + LIBRARY_PAGE_SIZE);
        setText(
          els.libraryPageInfo,
          t("common.paginationInfo", {
            from: pageStart + 1,
            to: pageEnd,
            total: totalItems,
            page: state.libraryPage + 1,
            pages: pageCount,
          })
        );
        if (els.libraryPrevPage) {
          els.libraryPrevPage.disabled = state.libraryPage <= 0;
        }
        if (els.libraryNextPage) {
          els.libraryNextPage.disabled = state.libraryPage >= pageCount - 1;
        }
      }
    }
  }

  function handleClipboardUrlDetected(payload) {
    const url = payload && typeof payload.url === "string" ? payload.url.trim() : "";
    if (!url) {
      return;
    }
    const platform =
      payload && typeof payload.platform === "string" && payload.platform.trim()
        ? payload.platform.trim()
        : t("common.linkWord");
    const modalOpen = isModalOpen();
    const hasInput = Boolean(els.urlInput && els.urlInput.value.trim());
    if (!modalOpen || !hasInput) {
      openNewDownloadModal();
      els.urlInput.value = url;
      handleUrlInput();
      showToast(t("toast.clipboardDetected", { platform }), "success");
    } else if (els.urlInput.value.trim() !== url) {
      showToast(t("toast.clipboardDetectedBusy", { platform }), "info");
    }
  }

  async function openExternalUrl(url) {
    try {
      await invoke("open_external_link", { url });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  function updateAboutUi() {
    if (!els.aboutEngineLabel) {
      return;
    }
    const engineKey =
      state.control === "running"
        ? "running"
        : state.control === "paused"
          ? "paused"
          : "stopped";
    els.aboutEngineDot.classList.remove("is-running", "is-paused", "is-stopped");
    els.aboutEngineDot.classList.add("is-" + engineKey);
    setText(
      els.aboutEngineLabel,
      engineKey === "running"
        ? t("common.engineActive")
        : engineKey === "paused"
          ? t("common.enginePausedAbout")
          : t("common.engineStoppedAbout")
    );
    if (els.aboutCheckUpdatesBtn) {
      els.aboutCheckUpdatesBtn.disabled = state.updatingCheck;
      setText(
        els.aboutCheckUpdatesBtn,
        state.updatingCheck ? t("about.checkingUpdates") : t("about.checkUpdates")
      );
    }
    const updateChannel = normalizeUpdateChannel(state.config.updateChannel);
    for (const [button, channel] of [
      [els.aboutChannelStable, "stable"],
      [els.aboutChannelBeta, "beta"],
    ]) {
      if (!button) {
        continue;
      }
      const active = updateChannel === channel;
      button.classList.toggle("is-active", active);
      button.setAttribute("aria-pressed", active ? "true" : "false");
      button.disabled = state.updateChannelBusy || state.liveUpdateInstalling;
    }
    setHidden(els.aboutChannelBadge, updateChannel !== "beta");
    setText(
      els.aboutChannelNote,
      t(updateChannel === "beta" ? "about.channelBetaNote" : "about.channelStableNote")
    );
    let showPanel = false;
    let text = "";
    let showRelease = false;
    let showInstall = false;
    const liveInfo = state.liveUpdate;
    const canLiveInstall = Boolean(
      state.updateInfo &&
        state.updateInfo.updateAvailable &&
        liveInfo &&
        liveInfo.available &&
        liveInfo.canInstall &&
        !isUpdateDismissed(state.updateInfo)
    );
    if (state.updatingCheck) {
      showPanel = true;
      text = t("updater.checkingGithub");
    } else if (state.updateError) {
      showPanel = true;
      text = state.updateError;
    } else if (state.updateInfo) {
      showPanel = true;
      if (state.updateInfo.updateAvailable) {
        text = t("updater.newVersionAvailable", {
          version: state.updateInfo.latestVersion,
          current: state.updateInfo.currentVersion,
        });
        if (liveInfo && liveInfo.portable) {
          text += " " + t("updater.portableNote");
        }
        if (canLiveInstall) {
          showInstall = true;
        } else {
          showRelease = true;
        }
      } else {
        text = t("updater.upToDate", { version: state.updateInfo.currentVersion });
      }
    }
    setHidden(els.aboutUpdatePanel, !showPanel);
    setText(els.aboutUpdateText, text);
    setHidden(els.aboutOpenReleaseBtn, !showRelease);
    if (els.aboutInstallUpdateBtn) {
      setHidden(els.aboutInstallUpdateBtn, !showInstall);
      els.aboutInstallUpdateBtn.disabled = state.liveUpdateInstalling;
    }
    applyUpdateNotification(state.updateInfo);
  }

  function readStorageValue(key) {
    try {
      return window.localStorage.getItem(key);
    } catch (_error) {
      return null;
    }
  }

  function writeStorageValue(key, value) {
    try {
      window.localStorage.setItem(key, String(value));
    } catch (_error) {
      // localStorage puede no estar disponible; el ajuste sigue activo en memoria.
    }
  }

  function readDismissedUpdateVersion() {
    const raw = readStorageValue(DISMISSED_UPDATE_KEY);
    return typeof raw === "string" ? raw.trim() : "";
  }

  function normalizeUpdateVersionLabel(value) {
    return String(value || "").trim().replace(/^[vV]/, "");
  }

  function isUpdateDismissed(info) {
    if (!info || !info.updateAvailable || !info.latestVersion) {
      return false;
    }
    const latest = normalizeUpdateVersionLabel(info.latestVersion);
    const dismissed = normalizeUpdateVersionLabel(state.dismissedUpdateVersion);
    return latest.length > 0 && latest === dismissed;
  }

  function applyUpdateNotification(info) {
    const available = Boolean(info && info.updateAvailable && info.latestVersion);
    const show = available && !isUpdateDismissed(info);
    const live = state.liveUpdate;
    const canInstall = show && Boolean(live && live.available && live.canInstall);
    if (els.navAboutBadge) {
      setHidden(els.navAboutBadge, !show);
    }
    if (els.updateBanner) {
      setHidden(els.updateBanner, !show);
      if (show) {
        setText(
          els.updateBannerText,
          t("updater.bannerAvailable", {
            version: normalizeUpdateVersionLabel(info.latestVersion),
          })
        );
      }
      if (els.updateBannerOpen) {
        setHidden(els.updateBannerOpen, canInstall);
      }
      if (els.updateBannerInstall) {
        setHidden(els.updateBannerInstall, !canInstall);
        els.updateBannerInstall.disabled = state.liveUpdateInstalling;
      }
      if (els.updateBannerDismiss) {
        els.updateBannerDismiss.disabled = state.liveUpdateInstalling;
      }
    }
    if (els.updatePillBtn) {
      const versionLabel = available ? normalizeUpdateVersionLabel(info.latestVersion) : "";
      const showPill = available && Boolean(versionLabel);
      setHidden(els.updatePillBtn, !showPill);
      if (showPill) {
        setText(els.updatePillText, t("updater.pillInstall", { version: versionLabel }));
        setAttr(
          els.updatePillBtn,
          "aria-label",
          t("updater.pillAria", { version: versionLabel })
        );
      }
      els.updatePillBtn.disabled = state.liveUpdateInstalling;
    }
    updateLiveUpdateProgressUi();
    updateUpdateModalContent();
  }

  function updateLiveUpdateProgressUi() {
    if (state.uiSuspended) {
      return;
    }
    const labels = {
      downloading: t("updater.modalStageDownloading"),
      verifying: t("updater.modalStageVerifying"),
      installing: t("updater.modalStageInstalling"),
      restarting: t("updater.modalStageInstalling"),
      error: t("updater.modalStageError"),
    };
    const visible = state.liveUpdateInstalling;
    const stageLabel = labels[state.liveUpdateStage] || labels.downloading;
    const percentValue = Math.max(0, Math.min(100, Math.round(state.liveUpdatePercent || 0)));
    for (const block of document.querySelectorAll("[data-update-progress]")) {
      setHidden(block, !visible);
      if (!visible) {
        continue;
      }
      setText(block.querySelector("[data-update-status]"), stageLabel);
      setText(block.querySelector("[data-update-percent]"), percentValue + "%");
      const track = block.querySelector(".update-progress-track");
      setAttr(track, "aria-valuenow", String(percentValue));
      const fill = block.querySelector("[data-update-fill]");
      if (fill) {
        fill.style.transform = "scaleX(" + (percentValue / 100).toFixed(4) + ")";
      }
    }
    if (els.updateModalError) {
      const errorText = state.liveUpdateError || "";
      setHidden(els.updateModalError, !errorText);
      if (errorText) {
        setText(els.updateModalError, errorText);
      }
    }
    if (els.updateModalProgress) {
      setHidden(els.updateModalProgress, !visible);
    }
  }

  function handleUpdateProgress(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const rawStage = typeof payload.stage === "string" ? payload.stage : "downloading";
    const stage = rawStage === "restarting" ? "installing" : rawStage;
    if (stage === "error") {
      return;
    }
    const downloaded = Number(payload.downloadedBytes);
    const total = payload.totalBytes === null || payload.totalBytes === undefined
      ? null
      : Number(payload.totalBytes);
    let percent = Number(payload.percent);
    if (!Number.isFinite(percent)) {
      percent =
        Number.isFinite(total) && total > 0 && Number.isFinite(downloaded)
          ? (downloaded / total) * 100
          : 0;
    }
    if (stage === "verifying" || stage === "installing") {
      percent = 100;
    }
    state.liveUpdateStage = stage;
    state.liveUpdateDownloaded = Number.isFinite(downloaded) ? downloaded : 0;
    state.liveUpdateTotal = Number.isFinite(total) && total > 0 ? total : null;
    state.liveUpdatePercent = Math.max(0, Math.min(100, percent));
    if (state.liveUpdateInstalling) {
      updateLiveUpdateProgressUi();
    }
  }

  function handleAppUpdateProgress(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const phase = typeof payload.phase === "string" ? payload.phase : "downloading";
    const downloaded = Number(payload.downloaded);
    const total = payload.total === null || payload.total === undefined
      ? null
      : Number(payload.total);
    if (phase === "error") {
      state.liveUpdateInstalling = false;
      state.liveUpdateStage = "error";
      state.liveUpdateError =
        typeof payload.message === "string" && payload.message.trim()
          ? payload.message.trim()
          : t("updater.modalStageError");
      updateUpdateModalContent();
      updateLiveUpdateProgressUi();
      return;
    }
    let percent =
      Number.isFinite(total) && total > 0 && Number.isFinite(downloaded)
        ? (downloaded / total) * 100
        : 0;
    if (phase === "verifying" || phase === "installing") {
      percent = 100;
    }
    state.liveUpdateStage = phase;
    state.liveUpdateDownloaded = Number.isFinite(downloaded) ? downloaded : 0;
    state.liveUpdateTotal = Number.isFinite(total) && total > 0 ? total : null;
    state.liveUpdatePercent = Math.max(0, Math.min(100, percent));
    if (state.liveUpdateInstalling) {
      updateLiveUpdateProgressUi();
    }
  }

  async function handleInstallLiveUpdate() {
    if (state.liveUpdateInstalling) {
      return;
    }
    const live = state.liveUpdate;
    if (!state.updateInfo || !state.updateInfo.updateAvailable || !live || !live.canInstall) {
      const message = t("updater.liveUnavailable");
      if (state.updateModalOpen) {
        state.liveUpdateError = message;
        updateUpdateModalContent();
        updateLiveUpdateProgressUi();
      }
      showToast(message, "info");
      return;
    }
    state.liveUpdateInstalling = true;
    state.liveUpdateError = "";
    state.liveUpdateStage = "downloading";
    state.liveUpdateDownloaded = 0;
    state.liveUpdateTotal = null;
    state.liveUpdatePercent = 0;
    updateAboutUi();
    updateUpdateModalContent();
    updateLiveUpdateProgressUi();
    try {
      await invoke("install_live_update");
      clearLastUpdateCheck();
      state.liveUpdateStage = "installing";
      state.liveUpdatePercent = 100;
      updateLiveUpdateProgressUi();
    } catch (error) {
      state.liveUpdateInstalling = false;
      state.liveUpdateStage = "error";
      state.liveUpdatePercent = 0;
      state.liveUpdateError = normalizeError(error);
      updateAboutUi();
      updateUpdateModalContent();
      updateLiveUpdateProgressUi();
      showToast(state.liveUpdateError, "error");
    }
  }

  function updateReleaseUrl() {
    const allowedPrefix = "https://github.com/Kernel-Panic92/mediaglassdownloader/";
    for (const candidate of [
      state.liveUpdate && state.liveUpdate.releaseUrl,
      state.updateInfo && state.updateInfo.releaseUrl,
    ]) {
      if (typeof candidate === "string" && candidate.trim().startsWith(allowedPrefix)) {
        return candidate.trim();
      }
    }
    return GITHUB_RELEASES_URL;
  }

  function selectLocalizedReleaseNotes(markdown, locale) {
    const source = String(markdown || "").replace(/\r\n?/g, "\n").trim();
    if (!source) {
      return "";
    }
    const lines = source.split("\n");
    const languageFromHeading = (line) => {
      if (!/^#{1,3}\s+/.test(line)) {
        return null;
      }
      const title = line.replace(/^#{1,3}\s+/, "").trim().toLowerCase();
      const hasEs = /español|espanol|spanish|🇪🇸/.test(title);
      const hasEn = /english|inglés|ingles|🇺🇸|🇬🇧/.test(title);
      if (hasEs && !hasEn) {
        return "es";
      }
      if (hasEn && !hasEs) {
        return "en";
      }
      return null;
    };
    const sections = [];
    let current = { lang: null, lines: [] };
    for (const line of lines) {
      const lang = languageFromHeading(line);
      if (lang) {
        sections.push(current);
        current = { lang, lines: [] };
        continue;
      }
      current.lines.push(line);
    }
    sections.push(current);
    const localized = sections.filter((section) => section.lang);
    if (localized.length > 0) {
      const selected = localized.find((section) => section.lang === locale) || localized[0];
      return selected.lines.join("\n").trim();
    }
    return source;
  }

  function localizeReleaseNoteHeading(rawTitle) {
    const lower = rawTitle.toLowerCase();
    if (/(nuevas funciones|new features)/.test(lower)) {
      return t("updater.notesFeatures");
    }
    if (/(correcciones|fixes|bug fixes)/.test(lower)) {
      return t("updater.notesFixes");
    }
    if (/(mejoras|improvements)/.test(lower)) {
      return t("updater.notesImprovements");
    }
    if (/(novedades|highlights)/.test(lower)) {
      return t("updater.notesHighlights");
    }
    return rawTitle;
  }

  function parseReleaseNotes(markdown, locale) {
    const selected = selectLocalizedReleaseNotes(markdown, locale);
    if (!selected) {
      return [];
    }
    const groups = [];
    let current = null;
    const ensureGroup = (title) => {
      current = { title, items: [] };
      groups.push(current);
      return current;
    };
    for (const rawLine of selected.split("\n")) {
      const line = rawLine.trim();
      if (!line || /^-{3,}$/.test(line) || /^\*{3,}$/.test(line)) {
        continue;
      }
      const headingMatch = line.match(/^#{1,4}\s+(.+)$/);
      if (headingMatch) {
        const rawTitle = headingMatch[1].replace(/\*\*/g, "").trim();
        if (rawTitle) {
          ensureGroup(localizeReleaseNoteHeading(rawTitle));
        }
        continue;
      }
      const bulletMatch = line.match(/^[-*•]\s+(.+)$/);
      const text = (bulletMatch ? bulletMatch[1] : line)
        .replace(/\*\*(.*?)\*\*/g, "$1")
        .replace(/`([^`]*)`/g, "$1")
        .trim();
      if (!text) {
        continue;
      }
      if (!current) {
        ensureGroup(t("updater.notesHighlights"));
      }
      current.items.push({ text, bullet: Boolean(bulletMatch) });
    }
    return groups.filter((group) => group.items.length > 0);
  }

  function renderUpdateNotes(container, markdown, locale) {
    if (!container) {
      return;
    }
    container.replaceChildren();
    const groups = parseReleaseNotes(markdown, locale);
    if (groups.length === 0) {
      const empty = document.createElement("p");
      empty.className = "update-notes-empty";
      empty.textContent = t("updater.notesEmpty");
      container.appendChild(empty);
      return;
    }
    for (const group of groups) {
      const section = document.createElement("section");
      section.className = "update-notes-group";
      const heading = document.createElement("h4");
      heading.className = "update-notes-group-title";
      heading.textContent = group.title;
      section.appendChild(heading);
      const list = document.createElement("ul");
      list.className = "update-notes-list";
      for (const item of group.items) {
        const li = document.createElement("li");
        li.className = item.bullet ? "update-notes-item" : "update-notes-item is-paragraph";
        li.textContent = item.text;
        list.appendChild(li);
      }
      section.appendChild(list);
      container.appendChild(section);
    }
  }

  function updateUpdateModalContent() {
    if (!els.updateModal) {
      return;
    }
    const info = state.updateInfo && typeof state.updateInfo === "object" ? state.updateInfo : {};
    const live = state.liveUpdate && typeof state.liveUpdate === "object" ? state.liveUpdate : {};
    const version = normalizeUpdateVersionLabel(
      live.version || info.version || info.latestVersion || ""
    );
    const current = normalizeUpdateVersionLabel(
      live.currentVersion || info.currentVersion || currentAppVersionLabel()
    );
    const channelValue = String(
      live.channel || info.channel || (version.includes("-") ? "beta" : "stable")
    )
      .trim()
      .toLowerCase();
    const channelLabel = t(
      channelValue === "beta" ? "updater.channelBeta" : "updater.channelStable"
    );
    const rawDate = live.pubDate || info.pubDate;
    const date = typeof rawDate === "string" ? rawDate.trim().slice(0, 10) : "";
    setText(
      els.updateModalTitle,
      version ? t("updater.modalTitle", { version }) : t("updater.modalTitle", { version: current })
    );
    setText(
      els.updateModalSubtitle,
      date
        ? t("updater.modalSubtitle", { channel: channelLabel, date })
        : t("updater.modalSubtitleNoDate", { channel: channelLabel })
    );
    setText(els.updateCurrentVersion, current ? "v" + current : "—");
    setText(els.updateNewVersion, version ? "v" + version : "—");
    const rawSize =
      live.sizeBytes !== undefined && live.sizeBytes !== null
        ? live.sizeBytes
        : info.sizeBytes;
    const sizeBytes = Number(rawSize);
    const hasSize = Number.isFinite(sizeBytes) && sizeBytes > 0;
    if (els.updateSizeChip) {
      setHidden(els.updateSizeChip, !hasSize);
      if (hasSize) {
        setText(
          els.updateSizeChip,
          t("updater.sizeChip", { size: (sizeBytes / 1048576).toFixed(1) })
        );
      }
    }
    renderUpdateNotes(
      els.updateNotesContainer,
      live.notes || info.notes || "",
      activeLocale()
    );
    const canInstall = Boolean(live && live.canInstall);
    const installing = state.liveUpdateInstalling;
    if (els.updateModalInstall) {
      els.updateModalInstall.disabled = installing || !canInstall;
    }
    if (els.updateModalLater) {
      els.updateModalLater.disabled = installing;
    }
    if (els.updateModalClose) {
      els.updateModalClose.disabled = installing;
    }
    if (els.updateModalGithub) {
      els.updateModalGithub.disabled = installing;
    }
  }

  function openUpdateModal() {
    if (!els.updateModal || !state.updateInfo || !state.updateInfo.updateAvailable) {
      return;
    }
    state.updateModalReturnFocus = document.activeElement;
    state.updateModalOpen = true;
    setHidden(els.updateModal, false);
    updateUpdateModalContent();
    updateLiveUpdateProgressUi();
    if (els.updateModalDialog && typeof els.updateModalDialog.focus === "function") {
      try {
        els.updateModalDialog.focus({ preventScroll: true });
      } catch (_error) {
        els.updateModalDialog.focus();
      }
    }
  }

  function closeUpdateModal() {
    if (!state.updateModalOpen || state.liveUpdateInstalling) {
      return;
    }
    state.updateModalOpen = false;
    if (els.updateModal) {
      setHidden(els.updateModal, true);
    }
    const previous = state.updateModalReturnFocus;
    state.updateModalReturnFocus = null;
    if (previous && typeof previous.focus === "function" && previous.isConnected) {
      try {
        previous.focus({ preventScroll: true });
      } catch (_error) {
        previous.focus();
      }
    }
  }

  function handleUpdateBannerOpen() {
    openExternalUrl(updateReleaseUrl());
  }

  function handleUpdateBannerDismiss() {
    if (state.liveUpdateInstalling || !state.updateInfo || !state.updateInfo.latestVersion) {
      return;
    }
    const version = normalizeUpdateVersionLabel(state.updateInfo.latestVersion);
    if (!version) {
      return;
    }
    state.dismissedUpdateVersion = version;
    writeStorageValue(DISMISSED_UPDATE_KEY, version);
    applyUpdateNotification(state.updateInfo);
    showToast(t("updater.dismissedToast", { version }), "info");
  }

  function currentAppVersionLabel() {
    const versionEl = document.querySelector(".sidebar-version");
    const raw = versionEl && versionEl.textContent ? versionEl.textContent.trim() : "";
    return raw.replace(/^MediaGlass\s+/i, "").trim();
  }

  function clearLastUpdateCheck() {
    try {
      window.localStorage.removeItem(LAST_UPDATE_CHECK_KEY);
      window.localStorage.removeItem(LAST_UPDATE_CHECK_VERSION_KEY);
    } catch (_error) {
      // localStorage puede no estar disponible; la marca en memoria se ignora.
    }
  }

  function readLastUpdateCheck() {
    const currentVersion = currentAppVersionLabel();
    const storedVersion = readStorageValue(LAST_UPDATE_CHECK_VERSION_KEY) || "";
    if (currentVersion && storedVersion && storedVersion !== currentVersion) {
      // Se acaba de instalar una versión nueva: reinicia el cooldown.
      clearLastUpdateCheck();
      return 0;
    }
    const value = Number(readStorageValue(LAST_UPDATE_CHECK_KEY));
    return Number.isFinite(value) && value > 0 ? value : 0;
  }

  function markUpdateCheckNow() {
    writeStorageValue(LAST_UPDATE_CHECK_KEY, String(Date.now()));
    const version = currentAppVersionLabel();
    if (version) {
      writeStorageValue(LAST_UPDATE_CHECK_VERSION_KEY, version);
    }
  }

  function autoUpdateCheckIntervalMs(channel) {
    const normalized = normalizeUpdateChannel(
      channel === undefined ? state.config.updateChannel : channel
    );
    return normalized === "beta"
      ? AUTO_UPDATE_CHECK_BETA_INTERVAL_MS
      : AUTO_UPDATE_CHECK_STABLE_INTERVAL_MS;
  }

  function clearAutoUpdateTimers() {
    if (state.autoUpdateTimer !== null) {
      window.clearTimeout(state.autoUpdateTimer);
      state.autoUpdateTimer = null;
    }
    if (state.autoUpdateInterval !== null) {
      window.clearInterval(state.autoUpdateInterval);
      state.autoUpdateInterval = null;
    }
  }

  async function fetchLiveUpdateInfo() {
    try {
      const live = await invoke("check_live_update");
      return live && typeof live === "object" ? live : null;
    } catch (_error) {
      return null;
    }
  }

  async function fetchUpdateInfo() {
    const info = await invoke("check_for_updates", {
      dismissedVersion: state.dismissedUpdateVersion || null,
    });
    if (!info || typeof info !== "object") {
      throw new Error(t("updater.invalidResponse"));
    }
    if (info.updateAvailable) {
      state.liveUpdate = await fetchLiveUpdateInfo();
    } else {
      state.liveUpdate = null;
    }
    return info;
  }

  async function performAutoUpdateCheck() {
    state.autoUpdateInFlight = true;
    state.autoUpdateSeq += 1;
    const seq = state.autoUpdateSeq;
    try {
      const info = await fetchUpdateInfo();
      if (seq !== state.autoUpdateSeq) {
        return;
      }
      state.updateInfo = info;
      state.updateError = null;
      applyUpdateNotification(info);
      if (state.activeView === "about") {
        updateAboutUi();
      }
    } catch (error) {
      if (seq !== state.autoUpdateSeq) {
        return;
      }
      // Fallo silencioso en segundo plano: solo un aviso discreto en Registro.
      appendLog({
        level: "warn",
        message: t("updater.autoCheckFailedLog", { error: normalizeError(error) }),
        timestamp: Date.now(),
      });
    } finally {
      if (seq === state.autoUpdateSeq) {
        state.autoUpdateInFlight = false;
      }
    }
  }

  function triggerAutoUpdateCheck() {
    markUpdateCheckNow();
    void performAutoUpdateCheck();
  }

  function scheduleAutoUpdateCheck(options) {
    const settings = options && typeof options === "object" ? options : {};
    clearAutoUpdateTimers();
    if (!state.config.autoCheckUpdates) {
      return;
    }
    const intervalMs = autoUpdateCheckIntervalMs();
    const now = Date.now();
    const lastCheck = readLastUpdateCheck();
    const due =
      Boolean(settings.immediate) || lastCheck <= 0 || now - lastCheck >= intervalMs;
    if (due) {
      const delay = settings.immediate ? 0 : AUTO_UPDATE_CHECK_DELAY_MS;
      state.autoUpdateTimer = window.setTimeout(() => {
        state.autoUpdateTimer = null;
        if (!state.config.autoCheckUpdates) {
          return;
        }
        triggerAutoUpdateCheck();
      }, delay);
    }
    state.autoUpdateInterval = window.setInterval(() => {
      if (!state.config.autoCheckUpdates) {
        return;
      }
      triggerAutoUpdateCheck();
    }, intervalMs);
  }

  async function handleUpdateChannelChange(channel) {
    const normalized = normalizeUpdateChannel(channel);
    if (state.updateChannelBusy || state.liveUpdateInstalling) {
      return;
    }
    if (normalizeUpdateChannel(state.config.updateChannel) === normalized) {
      return;
    }
    state.updateChannelBusy = true;
    updateAboutUi();
    try {
      const result = await invoke("set_update_channel", { channel: normalized });
      state.config = normalizeConfig(result);
      state.updateInfo = null;
      state.liveUpdate = null;
      state.updateError = null;
      applyUpdateNotification(null);
      clearLastUpdateCheck();
      if (state.config.autoCheckUpdates) {
        scheduleAutoUpdateCheck({ immediate: true });
      } else {
        triggerAutoUpdateCheck();
      }
      showToast(
        t("toast.updateChannelChanged", {
          channel: t(
            normalized === "beta" ? "about.channelBeta" : "about.channelStable"
          ),
        }),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error) || t("toast.updateChannelError"), "error");
    } finally {
      state.updateChannelBusy = false;
      updateAboutUi();
    }
  }

  async function handleCheckUpdates() {
    if (state.updatingCheck) {
      return;
    }
    state.updatingCheck = true;
    state.updateError = null;
    markUpdateCheckNow();
    updateAboutUi();
    try {
      const info = await fetchUpdateInfo();
      state.updateInfo = info;
      applyUpdateNotification(info);
      if (info.updateAvailable) {
        openUpdateModal();
      }
      if (info.updateAvailable && !isUpdateDismissed(info)) {
        showToast(t("updater.availableToast", { version: info.latestVersion }), "info");
      } else if (!info.updateAvailable) {
        showToast(t("updater.upToDateToast", { version: info.currentVersion }), "success");
      }
    } catch (error) {
      state.updateInfo = null;
      state.liveUpdate = null;
      state.updateError = normalizeError(error);
      applyUpdateNotification(null);
      showToast(state.updateError, "error");
    } finally {
      state.updatingCheck = false;
      updateAboutUi();
    }
  }

  function handleOpenUpdateRelease() {
    openExternalUrl(updateReleaseUrl());
  }

  async function handleQuitApp() {
    try {
      await invoke("quit_app");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleCopyDiagnostics() {
    if (!els.aboutDiagnosticsStatus) {
      return;
    }
    els.aboutDiagnosticsStatus.classList.remove("is-error", "is-ready");
    setText(els.aboutDiagnosticsStatus, t("about.copying"));
    try {
      await invoke("copy_diagnostic_info");
      els.aboutDiagnosticsStatus.classList.add("is-ready");
      setText(els.aboutDiagnosticsStatus, t("about.copied"));
      showToast(t("toast.diagnosticsCopied"), "success");
    } catch (error) {
      els.aboutDiagnosticsStatus.classList.add("is-error");
      setText(els.aboutDiagnosticsStatus, t("about.copyError"));
      showToast(normalizeError(error), "error");
    }
  }

  function handleToggleLicense() {
    if (!els.aboutLicenseText) {
      return;
    }
    const willShow = els.aboutLicenseText.hidden;
    setHidden(els.aboutLicenseText, !willShow);
    setText(els.aboutShowLicenseBtn, willShow ? t("about.hideLicense") : t("about.viewLicense"));
  }

  async function handleOpenKofi() {
    try {
      await invoke("open_kofi_page");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  function handleClipboardAutoEnqueueResult(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const raw = typeof payload.message === "string" ? payload.message.trim() : "";
    const message = localizeErrorMessage(raw, "");
    if (!message) {
      return;
    }
    showToast(message, payload.success ? "success" : "info");
  }

  function updateConfigControls() {
    if (!els.saveConfigBtn) {
      return;
    }
    const configBusy = state.savingConfig || state.pickingFolder;
    const accountBusy =
      state.pixivLoggingIn ||
      state.pixivLoginSaving ||
      state.pixivBrowserOpening ||
      state.xLoggingIn ||
      state.xForgetting ||
      state.xManualSaving ||
      state.xImportingCookies;

    els.folderInput.disabled = configBusy;
    els.browseBtn.disabled = configBusy;
    els.openDownloadsFolderBtn.disabled = configBusy;
    els.saveConfigBtn.disabled = configBusy;
    els.saveConfigBtn.classList.toggle("is-busy", state.savingConfig);
    for (const input of [
      els.prefMaxConcurrent,
      els.prefMaxConnections,
      els.prefSpeedLimit,
      els.prefAutoExtract,
      els.prefCreateExtractSubfolder,
      els.prefDeleteAfterExtract,
      els.prefMaxExtractSize,
      els.prefYoutubeQuality,
      els.prefAudioFormat,
      els.prefAudioQuality,
      els.prefEmbedMetadata,
      els.prefEmbedThumbnail,
      els.prefOrganize,
      els.prefMinimizeTray,
      els.prefNotifications,
      els.prefClipboard,
      els.prefClipboardMode,
    ]) {
      if (input) {
        input.disabled = configBusy;
      }
    }
    els.browseLabel.textContent = state.pickingFolder
      ? t("common.opening")
      : t("settings.browse");
    setText(
      els.saveConfigLabel,
      state.savingConfig ? t("settings.saving") : t("settings.save")
    );

    if (els.tokenInput) {
      els.tokenInput.disabled = accountBusy;
    }
    if (els.saveTokenBtn) {
      els.saveTokenBtn.disabled = accountBusy;
      setText(
        els.saveTokenBtn,
        state.pixivLoginSaving ? t("accounts.saving") : t("accounts.saveToken")
      );
    }
    if (els.forgetTokenBtn) {
      els.forgetTokenBtn.disabled = accountBusy;
    }
    if (els.updateYtdlpBtn) {
      els.updateYtdlpBtn.disabled = state.updatingYtDlp;
    }
    if (els.accountsYtdlpUpdateBtn) {
      els.accountsYtdlpUpdateBtn.disabled = state.updatingYtDlp;
    }
    updateYtDlpUi();
    updateAccountsUi();
  }

  /* ---------------------------------------------------------------------
     Cola: agrupación por lotes, filtros, dashboard y DOM en sitio
     --------------------------------------------------------------------- */

  const FILTERS = {
    all: { emptyTitleKey: "downloads.emptyTitle", emptyTextKey: "downloads.emptyText" },
    active: { emptyTitleKey: "downloads.emptyActiveTitle", emptyTextKey: "downloads.emptyActiveText" },
    completed: {
      emptyTitleKey: "downloads.emptyCompletedTitle",
      emptyTextKey: "downloads.emptyCompletedText",
    },
    failed: { emptyTitleKey: "downloads.emptyFailedTitle", emptyTextKey: "downloads.emptyFailedText" },
  };

  function statusInfo(status) {
    if (typeof status === "string") {
      const key = hasOwn(STATUS, status) ? status : "queued";
      return { key, label: t(STATUS[key].labelKey), reason: "" };
    }
    if (status && typeof status === "object") {
      const raw = typeof status.state === "string" ? status.state : "queued";
      const key = hasOwn(STATUS, raw) ? raw : "queued";
      const reason = typeof status.reason === "string" ? status.reason : "";
      return { key, label: t(STATUS[key].labelKey), reason };
    }
    return { key: "queued", label: t(STATUS.queued.labelKey), reason: "" };
  }

  function countTasks() {
    const counts = { queued: 0, downloading: 0, paused: 0, completed: 0, failed: 0 };
    for (const task of state.tasks) {
      counts[statusInfo(task.status).key] += 1;
    }
    return counts;
  }

  function isActiveStatus(key) {
    return key === "queued" || key === "downloading" || key === "paused";
  }

  function isFinitePositive(value) {
    return typeof value === "number" && Number.isFinite(value) && value > 0;
  }

  function parentDirOf(pathValue) {
    const value = typeof pathValue === "string" ? pathValue : "";
    const index = Math.max(value.lastIndexOf("\\"), value.lastIndexOf("/"));
    return index > 0 ? value.slice(0, index) : "";
  }

  function taskGroupId(task) {
    if (typeof task.group_id === "string" && task.group_id.trim()) {
      return task.group_id.trim();
    }
    const dir = parentDirOf(task.dest_path || "");
    return "legacy-" + (dir || task.id);
  }

  function taskGroupTitle(task) {
    if (typeof task.group_title === "string" && task.group_title.trim()) {
      return task.group_title.trim();
    }
    const provider =
      typeof task.provider === "string" && task.provider.trim() ? task.provider.trim() : "";
    return provider || t("common.downloadsWord");
  }

  function taskGroupDir(task) {
    if (typeof task.group_dir === "string" && task.group_dir.trim()) {
      return task.group_dir.trim();
    }
    return parentDirOf(task.dest_path || "");
  }

  function setText(element, value) {
    if (element && element.textContent !== value) {
      element.textContent = value;
    }
  }

  function setHidden(element, hidden) {
    if (element && element.hidden !== hidden) {
      element.hidden = hidden;
    }
  }

  function setAttr(element, name, value) {
    if (element && element.getAttribute(name) !== value) {
      element.setAttribute(name, value);
    }
  }

  function removeAttr(element, name) {
    if (element && element.hasAttribute(name)) {
      element.removeAttribute(name);
    }
  }

  function setClass(element, className, enabled) {
    if (element && element.classList.contains(className) !== enabled) {
      element.classList.toggle(className, enabled);
    }
  }

  const barScaleCache = new WeakMap();

  /// Barras de progreso compuestas con transform: scaleX (sin reflow).
  function setBarScale(element, fraction) {
    if (!element) {
      return;
    }
    const clamped = Math.max(0, Math.min(1, Number.isFinite(fraction) ? fraction : 0));
    const value = "scaleX(" + clamped.toFixed(4) + ")";
    if (barScaleCache.get(element) !== value) {
      element.style.transform = value;
      barScaleCache.set(element, value);
    }
  }

  function clearBarScale(element) {
    if (!element) {
      return;
    }
    barScaleCache.delete(element);
    if (element.style.transform) {
      element.style.transform = "";
    }
  }

  function taskVisualSignature(task) {
    const info = statusInfo(task.status);
    return [
      info.key,
      info.reason,
      finiteNumber(task.downloaded_bytes),
      typeof task.total_bytes === "number" && Number.isFinite(task.total_bytes)
        ? String(task.total_bytes)
        : "n",
      typeof task.error === "string" ? task.error : "",
      Number(task.attempts) || 0,
      typeof task.title === "string" ? task.title : "",
      typeof task.file_name === "string" ? task.file_name : "",
      Number(task.page) || 1,
      Number(task.page_count) || 1,
      typeof task.provider === "string" ? task.provider : "",
      typeof task.dest_path === "string" ? task.dest_path : "",
      typeof task.thumbnail_url === "string" ? task.thumbnail_url : "",
      taskPriority(task),
    ].join("|");
  }

  function providerClass(provider) {
    const normalized = String(provider || "").trim().toLowerCase();
    if (normalized === "pixiv") {
      return "provider-pixiv";
    }
    if (normalized === "x" || normalized === "twitter") {
      return "provider-x";
    }
    if (normalized === "youtube" || normalized === "youtube music") {
      return "provider-youtube";
    }
    if (normalized === "directo" || normalized === "direct") {
      return "provider-direct";
    }
    const hosterClass = HOSTER_CLASS_MAP[normalized];
    if (hosterClass) {
      return "provider-" + hosterClass;
    }
    const ytdlpPlatform = YTDLP_PLATFORMS.find(
      (platform) => platform.toLowerCase() === normalized
    );
    if (ytdlpPlatform) {
      return "provider-" + ytdlpPlatform.toLowerCase();
    }
    return "provider-other";
  }

  function rebuildGroups() {
    const groups = [];
    const groupIndex = new Map();
    const taskIndex = new Map();

    for (const task of state.tasks) {
      taskIndex.set(task.id, task);
      state.taskStatusKeys.set(task.id, statusInfo(task.status).key);
      const gid = taskGroupId(task);
      let group = groupIndex.get(gid);
      if (!group) {
        group = {
          id: gid,
          title: taskGroupTitle(task),
          dir: taskGroupDir(task),
          provider:
            typeof task.provider === "string" && task.provider.trim()
              ? task.provider.trim()
              : t("common.providerDownload"),
          tasks: [],
        };
        groupIndex.set(gid, group);
        groups.push(group);
      }
      group.tasks.push(task);
    }

    state.groups = groups;
    state.groupIndex = groupIndex;
    state.taskIndex = taskIndex;

    for (const taskId of Array.from(state.selectedTaskIds)) {
      if (!taskIndex.has(taskId)) {
        state.selectedTaskIds.delete(taskId);
      }
    }
    for (const taskId of Array.from(state.extractionStatus.keys())) {
      if (!taskIndex.has(taskId)) {
        state.extractionStatus.delete(taskId);
      }
    }

    for (const gid of Array.from(state.groupCollapsed.keys())) {
      if (!groupIndex.has(gid)) {
        state.groupCollapsed.delete(gid);
      }
    }
    for (const gid of Array.from(state.removingGroups)) {
      if (!groupIndex.has(gid)) {
        state.removingGroups.delete(gid);
      }
    }
    for (const [taskId] of Array.from(state.taskSpeeds.entries())) {
      const task = taskIndex.get(taskId);
      if (!task || statusInfo(task.status).key !== "downloading") {
        state.taskSpeeds.delete(taskId);
      }
    }
  }

  function groupStats(group) {
    const stats = {
      total: group.tasks.length,
      completed: 0,
      failed: 0,
      queued: 0,
      downloading: 0,
      paused: 0,
      active: 0,
      percent: 0,
    };
    for (const task of group.tasks) {
      const key = statusInfo(task.status).key;
      if (hasOwn(stats, key)) {
        stats[key] += 1;
      }
    }
    stats.active = stats.queued + stats.downloading + stats.paused;
    stats.percent = stats.total > 0 ? Math.round((stats.completed / stats.total) * 100) : 0;
    return stats;
  }

  function groupSubText(stats) {
    if (stats.failed > 0) {
      return stats.failed === 1
        ? t("downloads.groupFailedOne")
        : t("downloads.groupFailedMany", { count: stats.failed });
    }
    if (stats.downloading > 0) {
      return t("downloads.groupDownloading");
    }
    if (stats.paused > 0) {
      return t("downloads.groupPaused");
    }
    if (stats.total > 0 && stats.completed === stats.total) {
      return t("downloads.groupComplete");
    }
    return t("downloads.groupQueued");
  }

  function matchesFilter(task, filter) {
    const key = statusInfo(task.status).key;
    if (filter === "active") {
      return isActiveStatus(key);
    }
    if (filter === "completed") {
      return key === "completed";
    }
    if (filter === "failed") {
      return key === "failed";
    }
    return true;
  }

  function formatNumberLocale(value, maximumFractionDigits, minimumFractionDigits) {
    const safe = typeof value === "number" && Number.isFinite(value) ? value : 0;
    try {
      return safe.toLocaleString(activeLocale() === "en" ? "en-US" : "es-ES", {
        maximumFractionDigits,
        minimumFractionDigits: minimumFractionDigits || 0,
      });
    } catch (_error) {
      return safe.toFixed(maximumFractionDigits);
    }
  }

  function formatSpeed(bytesPerSecond) {
    if (!isFinitePositive(bytesPerSecond)) {
      return "0 KB/s";
    }
    if (bytesPerSecond >= 1024 * 1024) {
      return (
        formatNumberLocale(bytesPerSecond / (1024 * 1024), 2) + " MB/s"
      );
    }
    return formatNumberLocale(Math.max(bytesPerSecond / 1024, 1), 0) + " KB/s";
  }

  function formatDataSize(bytes) {
    const value = finiteNumber(bytes);
    if (value <= 0) {
      return "0 MB";
    }
    if (value >= 1024 * 1024 * 1024) {
      return formatNumberLocale(value / (1024 * 1024 * 1024), 2) + " GB";
    }
    const megabytes = value / (1024 * 1024);
    return formatNumberLocale(megabytes, megabytes >= 100 ? 1 : 2) + " MB";
  }

  function formatEta(seconds) {
    if (!Number.isFinite(seconds) || seconds < 0) {
      return "~<1 s";
    }
    const totalSeconds = Math.max(1, Math.ceil(seconds));
    if (totalSeconds < 60) {
      return "~" + totalSeconds + " s";
    }
    const totalMinutes = Math.ceil(totalSeconds / 60);
    if (totalMinutes < 60) {
      return "~" + totalMinutes + " min";
    }
    const hours = Math.floor(totalMinutes / 60);
    const minutes = totalMinutes % 60;
    return minutes > 0 ? "~" + hours + " h " + minutes + " min" : "~" + hours + " h";
  }

  function syncChildOrder(container, desired) {
    for (let index = 0; index < desired.length; index += 1) {
      const node = desired[index];
      const current = container.children[index] || null;
      if (current !== node) {
        container.insertBefore(node, current);
      }
    }
    while (container.children.length > desired.length) {
      if (!container.lastElementChild) {
        break;
      }
      container.lastElementChild.remove();
    }
  }

  function ensureGroupElement(group) {
    let refs = state.groupElements.get(group.id);
    if (refs) {
      return refs;
    }
    const fragment = els.groupTemplate.content.cloneNode(true);
    const root = fragment.querySelector(".group-card");
    if (!root) {
      return null;
    }
    root.dataset.groupId = group.id;
    const hit = (selector) => root.querySelector(selector);
    refs = {
      root,
      checkbox: hit(".group-checkbox"),
      badge: hit(".provider-badge"),
      title: hit(".group-title"),
      sub: hit(".group-sub"),
      fileCount: hit(".group-file-count"),
      counter: hit(".group-counter"),
      progress: hit(".group-progress"),
      fill: hit(".group-progress-fill"),
      taskList: hit(".group-task-list"),
      openBtn: hit('[data-group-action="open"]'),
      removeBtn: hit('[data-group-action="remove"]'),
      removeLabel: hit(".group-remove-label"),
      toggleBtn: hit('[data-group-action="toggle"]'),
      toggleLabel: hit(".group-toggle-label"),
      dragHandle: hit(".group-drag-handle"),
      prioritySelect: hit(".group-priority-select"),
      pauseBtn: hit('[data-group-action="pause"]'),
      resumeBtn: hit('[data-group-action="resume"]'),
      cancelBtn: hit('[data-group-action="cancel"]'),
      topBtn: hit('[data-group-action="top"]'),
      extractionBadge: hit(".group-extraction-badge"),
    };
    const gid = group.id;
    refs.openBtn.addEventListener("click", () => {
      handleOpenGroup(gid);
    });
    refs.removeBtn.addEventListener("click", () => {
      handleRemoveGroup(gid);
    });
    refs.toggleBtn.addEventListener("click", () => {
      toggleGroup(gid);
    });
    if (refs.checkbox) {
      refs.checkbox.addEventListener("change", () => {
        setGroupSelection(gid, refs.checkbox.checked);
      });
    }
    if (refs.prioritySelect) {
      refs.prioritySelect.addEventListener("change", () => {
        void handleSetBatchPriority(gid, refs.prioritySelect.value);
      });
    }
    if (refs.pauseBtn) {
      refs.pauseBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleBatchAction(gid, "pause");
      });
    }
    if (refs.resumeBtn) {
      refs.resumeBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleBatchAction(gid, "resume");
      });
    }
    if (refs.cancelBtn) {
      refs.cancelBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleBatchAction(gid, "cancel");
      });
    }
    if (refs.topBtn) {
      refs.topBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleMoveToTop({ groupId: gid });
      });
    }
    setupDragAndDrop(
      root,
      refs.dragHandle,
      () => ({ kind: "group", id: gid }),
      () => ({ kind: "group", id: gid })
    );
    applyDragHandleState(refs.dragHandle);
    state.groupElements.set(gid, refs);
    els.groupList.appendChild(root);
    return refs;
  }

  function taskOpenablePath(task) {
    if (
      task &&
      task.post_process &&
      task.post_process.type === "ugoira_to_gif" &&
      typeof task.post_process.output_gif_path === "string" &&
      task.post_process.output_gif_path
    ) {
      return task.post_process.output_gif_path;
    }
    return task && typeof task.dest_path === "string" ? task.dest_path : "";
  }

  const PLAYABLE_MEDIA_RULES = {
    mp3: { kind: "audio" },
    m4a: { kind: "audio" },
    aac: { kind: "audio" },
    opus: { kind: "audio" },
    ogg: { kind: "audio" },
    flac: { kind: "audio" },
    wav: { kind: "audio" },
    mp4: { kind: "video" },
    webm: { kind: "video" },
    png: { kind: "image" },
    jpg: { kind: "image" },
    jpeg: { kind: "image" },
    webp: { kind: "image" },
    gif: { kind: "image" },
  };

  function playableMediaForTask(task) {
    const pathValue = taskOpenablePath(task);
    const match = /\.([a-z0-9]+)$/i.exec(pathValue);
    if (!match) {
      return null;
    }
    return PLAYABLE_MEDIA_RULES[match[1].toLowerCase()] || null;
  }

  function visiblePlayableTaskIds(kind) {
    const terms = currentSearchTerms();
    const ids = [];
    for (const group of state.groups) {
      for (const task of group.tasks) {
        const media = playableMediaForTask(task);
        if (!media || media.kind !== kind) {
          continue;
        }
        if (statusInfo(task.status).key !== "completed") {
          continue;
        }
        if (matchesCurrentView(task, group, terms)) {
          ids.push(task.id);
        }
      }
    }
    return ids;
  }

  async function handlePlayTask(taskId) {
    const task = state.taskIndex.get(taskId);
    if (!task || statusInfo(task.status).key !== "completed") {
      return;
    }
    const media = playableMediaForTask(task);
    const player = window.MediaGlassPlayer;
    if (!media || !player || typeof player.openTask !== "function") {
      return;
    }
    const queueIds = media.kind === "audio" ? visiblePlayableTaskIds("audio") : undefined;
    await player.openTask(taskId, queueIds);
  }

  async function handleOpenTaskFile(taskId) {
    const task = state.taskIndex.get(taskId);
    if (!task || statusInfo(task.status).key !== "completed") {
      return;
    }
    const path = taskOpenablePath(task);
    if (!path) {
      showToast(t("toast.fileNotFound"), "error");
      return;
    }
    try {
      await invoke("open_file", { path });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  function ensureTaskElement(task, groupRefs) {
    let refs = state.taskElements.get(task.id);
    if (refs) {
      return refs;
    }
    const fragment = els.taskTemplate.content.cloneNode(true);
    const root = fragment.querySelector(".task-item");
    if (!root) {
      return null;
    }
    root.dataset.taskId = task.id;
    root.dataset.groupId = taskGroupId(task);
    const hit = (selector) => root.querySelector(selector);
    refs = {
      root,
      icon: hit(".task-icon"),
      thumb: hit(".item-thumb"),
      checkbox: hit(".task-checkbox"),
      title: hit(".task-title"),
      meta: hit(".task-meta"),
      progress: hit(".task-progress"),
      fill: hit(".task-progress-fill"),
      bytes: hit(".task-bytes"),
      attempts: hit(".task-attempts"),
      error: hit(".task-error"),
      statusLabel: hit(".task-status-label"),
      percent: hit(".task-percent"),
      playBtn: hit(".task-play-btn"),
      playLabel: hit(".task-play-label"),
      folderBtn: hit(".task-folder-btn"),
      openBtn: hit(".task-open-btn"),
      removeBtn: hit(".task-remove-btn"),
      topBtn: hit(".task-top-btn"),
      extractBtn: hit(".task-extract-btn"),
      extractionBadge: hit(".task-extraction-badge"),
      prioritySelect: hit(".task-priority-select"),
      dragHandle: hit(".task-drag-handle"),
    };
    if (refs.checkbox) {
      refs.checkbox.addEventListener("change", () => {
        setTaskSelection(task.id, refs.checkbox.checked);
      });
    }
    if (refs.playBtn) {
      refs.playBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handlePlayTask(task.id);
      });
    }
    if (refs.folderBtn) {
      refs.folderBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        handleOpenGroup(taskGroupId(task));
      });
    }
    if (refs.openBtn) {
      refs.openBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        handleOpenTaskFile(task.id);
      });
    }
    if (refs.removeBtn) {
      refs.removeBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        openDeleteModal({ kind: "tasks", ids: [task.id] });
      });
    }
    if (refs.prioritySelect) {
      refs.prioritySelect.addEventListener("change", (event) => {
        event.stopPropagation();
        void handleSetTaskPriority(task.id, refs.prioritySelect.value);
      });
    }
    if (refs.topBtn) {
      refs.topBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleMoveToTop({ ids: [task.id] });
      });
    }
    if (refs.extractBtn) {
      refs.extractBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        void handleExtractTaskNow(task.id);
      });
    }
    setupDragAndDrop(
      root,
      refs.dragHandle,
      () => ({ kind: "task", id: task.id }),
      () => ({ kind: "task", id: task.id })
    );
    applyDragHandleState(refs.dragHandle);
    root.addEventListener("dblclick", (event) => {
      if (
        event.target &&
        event.target.closest &&
        event.target.closest("button, input, label, .select-check")
      ) {
        return;
      }
      handleOpenTaskFile(task.id);
    });
    state.taskElements.set(task.id, refs);
    groupRefs.taskList.appendChild(root);
    return refs;
  }

  function syncTaskStatic(refs, task) {
    const titleText =
      typeof task.title === "string" && task.title.trim()
        ? task.title.trim()
        : typeof task.file_name === "string" && task.file_name
          ? task.file_name
          : t("common.providerDownload");
    if (refs.title.textContent !== titleText) {
      refs.title.textContent = titleText;
      refs.title.title = titleText;
    }

    const provider =
      typeof task.provider === "string" && task.provider.trim()
        ? task.provider.trim()
        : t("common.providerDownload");
    const metaParts = [provider];
    if (Number(task.page_count) > 1) {
      metaParts.push(
        t("common.pageOf", {
          page: Number(task.page) || 1,
          total: Number(task.page_count),
        })
      );
    }
    if (typeof task.file_name === "string" && task.file_name) {
      metaParts.push(task.file_name);
    }
    const metaText = metaParts.join(" · ");
    if (refs.meta.textContent !== metaText) {
      refs.meta.textContent = metaText;
      refs.meta.title =
        typeof task.dest_path === "string" && task.dest_path ? task.dest_path : metaText;
    }
  }

  function applyTaskToElement(task) {
    const refs = state.taskElements.get(task.id);
    if (!refs) {
      return;
    }

    const info = statusInfo(task.status);
    const statusClass = "task-item status-" + info.key;
    if (refs.root.className !== statusClass) {
      refs.root.className = statusClass;
    }
    applyThumbnail(refs.thumb, task.thumbnail_url);
    setText(refs.statusLabel, info.label);

    const downloaded = finiteNumber(task.downloaded_bytes);
    const hasTotal =
      typeof task.total_bytes === "number" &&
      Number.isFinite(task.total_bytes) &&
      task.total_bytes > 0;
    const total = hasTotal ? task.total_bytes : null;

    let percent = 0;
    if (info.key === "completed") {
      percent = 100;
    } else if (total !== null) {
      percent = Math.max(0, Math.min(100, (downloaded / total) * 100));
    }
    const indeterminate = info.key === "downloading" && total === null;
    setClass(refs.progress, "is-indeterminate", indeterminate);

    if (indeterminate) {
      removeAttr(refs.progress, "aria-valuenow");
      setAttr(refs.progress, "aria-valuetext", t("common.calculatingSize"));
      clearBarScale(refs.fill);
      setText(refs.percent, "…");
    } else {
      const rounded = Math.round(percent);
      setAttr(refs.progress, "aria-valuenow", String(rounded));
      setAttr(refs.progress, "aria-valuetext", rounded + "%");
      setBarScale(refs.fill, percent / 100);
      setText(
        refs.percent,
        total === null && info.key !== "completed" ? "—" : rounded + "%"
      );
    }

    let bytesText;
    if (info.key === "completed") {
      bytesText = formatBytes(downloaded || total || 0);
    } else if (total !== null) {
      bytesText = t("common.ofTotal", {
        downloaded: formatBytes(downloaded),
        total: formatBytes(total),
      });
    } else if (info.key === "queued") {
      bytesText = t("common.waiting");
    } else if (downloaded > 0) {
      bytesText = t("common.downloadedBytes", { size: formatBytes(downloaded) });
    } else if (info.key === "downloading") {
      bytesText = t("common.starting");
    } else {
      bytesText = t("common.noData");
    }
    setText(refs.bytes, bytesText);

    const attempts = Number(task.attempts) || 0;
    const showAttempts = info.key === "downloading" && attempts > 0;
    setHidden(refs.attempts, !showAttempts);
    setText(
      refs.attempts,
      showAttempts
        ? t("common.retryCount", {
            current: Math.min(attempts, MAX_RETRIES),
            max: MAX_RETRIES,
          })
        : ""
    );
    if (showAttempts && typeof task.error === "string" && task.error) {
      setAttr(refs.attempts, "title", task.error);
    } else {
      removeAttr(refs.attempts, "title");
    }

    const errorText =
      info.key === "failed"
        ? info.reason || (typeof task.error === "string" && task.error) || t("common.unknownError")
        : "";
    setHidden(refs.error, !errorText);
    setText(refs.error, errorText);
    if (errorText) {
      setAttr(refs.error, "title", errorText);
    } else {
      removeAttr(refs.error, "title");
    }

    const completed = info.key === "completed";
    const playableMedia = completed ? playableMediaForTask(task) : null;
    setHidden(refs.playBtn, !playableMedia);
    if (playableMedia) {
      const isAudio = playableMedia.kind === "audio";
      const label = t(isAudio ? "player.play" : "player.preview");
      const displayName =
        (typeof task.file_name === "string" && task.file_name) ||
        (typeof task.title === "string" && task.title) ||
        "";
      const titleText = t(isAudio ? "player.playTitle" : "player.previewTitle", {
        name: displayName,
      });
      setText(refs.playLabel, label);
      setAttr(refs.playBtn, "title", titleText);
      setAttr(refs.playBtn, "aria-label", titleText);
      refs.playBtn.dataset.mediaKind = playableMedia.kind;
    } else {
      removeAttr(refs.playBtn, "title");
      removeAttr(refs.playBtn, "aria-label");
      delete refs.playBtn.dataset.mediaKind;
    }
    const taskGroup = state.groupIndex.get(taskGroupId(task));
    const isSingleGroup = Boolean(taskGroup && taskGroup.tasks.length === 1);
    const showFolder = completed && isSingleGroup && Boolean(taskGroup && taskGroup.dir);
    setHidden(refs.folderBtn, !showFolder);
    if (showFolder) {
      setAttr(
        refs.folderBtn,
        "title",
        t("downloads.groupOpenTitleWithDir", { dir: taskGroup.dir })
      );
      setAttr(refs.folderBtn, "aria-label", t("downloads.groupOpenLabel"));
    } else {
      removeAttr(refs.folderBtn, "title");
      removeAttr(refs.folderBtn, "aria-label");
    }
    setHidden(refs.openBtn, !completed);
    if (completed) {
      setAttr(
        refs.openBtn,
        "title",
        t("downloads.taskOpenTitle", { name: task.file_name })
      );
      setAttr(
        refs.openBtn,
        "aria-label",
        t("downloads.taskOpenAria", { name: task.file_name })
      );
    } else {
      removeAttr(refs.openBtn, "title");
      removeAttr(refs.openBtn, "aria-label");
    }

    if (refs.prioritySelect) {
      const priority = taskPriority(task);
      if (refs.prioritySelect.value !== priority) {
        refs.prioritySelect.value = priority;
      }
      refs.prioritySelect.dataset.priority = priority;
      refs.prioritySelect.setAttribute("aria-label", t("downloads.taskPriorityAria"));
    }

    const selected = state.selectedTaskIds.has(task.id);
    if (refs.checkbox) {
      refs.checkbox.checked = selected;
    }
    setClass(refs.root, "is-selected", selected);

    applyTaskExtractionUi(task);
    state.taskSignatures.set(task.id, taskVisualSignature(task));
    state.taskStatusKeys.set(task.id, info.key);
  }

  function updateGroupCard(groupId) {
    const refs = state.groupElements.get(groupId);
    const group = state.groupIndex.get(groupId);
    if (!refs || !group) {
      return;
    }
    const stats = groupStats(group);
    const removing = state.removingGroups.has(groupId);
    const groupPriority = group.tasks.length > 0 ? taskPriority(group.tasks[0]) : "normal";
    const actionBusy = state.groupActionBusy.has(groupId);
    const extractionInfo = groupExtractionBadgeInfo(group);
    const extractionKey = extractionInfo
      ? extractionInfo.className + ":" + extractionInfo.text + ":" + extractionInfo.title
      : "";
    const signature = [
      group.provider,
      group.title,
      group.dir,
      stats.total,
      stats.completed,
      stats.failed,
      stats.queued,
      stats.downloading,
      stats.paused,
      removing ? "1" : "0",
      groupPriority,
      actionBusy ? "1" : "0",
      extractionKey,
      activeLocale(),
    ].join("|");
    if (state.groupSignatures.get(groupId) === signature) {
      return;
    }

    const badgeClass = "provider-badge " + providerClass(group.provider);
    if (refs.badge.className !== badgeClass) {
      refs.badge.className = badgeClass;
    }
    setText(refs.badge, group.provider);
    setText(
      refs.fileCount,
      t(stats.total === 1 ? "common.fileSingular" : "common.filePlural", {
        count: stats.total,
      })
    );
    setText(refs.title, group.title);
    setAttr(refs.title, "title", group.dir ? group.title + " — " + group.dir : group.title);
    setText(refs.sub, groupSubText(stats));
    setText(
      refs.counter,
      stats.completed + " / " + stats.total + " · " + stats.percent + "%"
    );
    setAttr(refs.progress, "aria-valuenow", String(stats.percent));
    setAttr(
      refs.progress,
      "aria-valuetext",
      t("dashboard.countCompleted", {
        done: stats.completed,
        total: stats.total,
      }) +
        " (" +
        stats.percent +
        "%)"
    );
    setBarScale(refs.fill, stats.percent / 100);

    setClass(refs.root, "is-complete", stats.total > 0 && stats.completed === stats.total);
    setClass(refs.root, "has-failed", stats.failed > 0);

    const openDisabled = !group.dir;
    if (refs.openBtn.disabled !== openDisabled) {
      refs.openBtn.disabled = openDisabled;
    }
    setAttr(
      refs.openBtn,
      "title",
      group.dir
        ? t("downloads.groupOpenTitleWithDir", { dir: group.dir })
        : t("downloads.groupOpenUnavailable")
    );

    if (refs.removeBtn.disabled !== removing) {
      refs.removeBtn.disabled = removing;
    }
    setText(
      refs.removeLabel,
      removing ? t("downloads.groupRemoving") : t("downloads.groupRemoveLabel")
    );

    if (refs.prioritySelect) {
      if (refs.prioritySelect.value !== groupPriority) {
        refs.prioritySelect.value = groupPriority;
      }
      refs.prioritySelect.dataset.priority = groupPriority;
      refs.prioritySelect.setAttribute("aria-label", t("downloads.groupPriorityAria"));
    }
    if (refs.pauseBtn) {
      refs.pauseBtn.disabled = actionBusy || stats.queued + stats.downloading === 0;
    }
    if (refs.resumeBtn) {
      refs.resumeBtn.disabled = actionBusy || stats.paused + stats.failed === 0;
    }
    if (refs.cancelBtn) {
      refs.cancelBtn.disabled =
        actionBusy || stats.queued + stats.downloading + stats.paused === 0;
    }
    if (refs.topBtn) {
      refs.topBtn.disabled = actionBusy;
    }
    if (refs.extractionBadge) {
      if (!extractionInfo) {
        setHidden(refs.extractionBadge, true);
        setText(refs.extractionBadge, "");
        refs.extractionBadge.className = "extraction-badge group-extraction-badge";
        removeAttr(refs.extractionBadge, "title");
      } else {
        refs.extractionBadge.className =
          "extraction-badge group-extraction-badge " + extractionInfo.className;
        setText(refs.extractionBadge, extractionInfo.text);
        if (extractionInfo.title) {
          setAttr(refs.extractionBadge, "title", extractionInfo.title);
        } else {
          removeAttr(refs.extractionBadge, "title");
        }
        setHidden(refs.extractionBadge, false);
      }
    }

    state.groupSignatures.set(groupId, signature);
  }

  function syncQueueView() {
    rebuildGroups();
    if (state.uiSuspended) {
      state.queueSyncPending = true;
      return;
    }
    state.queueSyncPending = false;
    state.pendingProgressTasks.clear();
    state.pendingProgressGroups.clear();

    applyVisibility();
    updateQueueSummary();
    updateFilterCounts();
    updateDashboard();
    updateControls();
    refreshLibraryIfChanged();
  }

  function readStoredFilter() {
    try {
      const raw = window.localStorage.getItem(DOWNLOADS_FILTER_KEY);
      return raw && hasOwn(FILTERS, raw) ? raw : null;
    } catch (_error) {
      return null;
    }
  }

  function persistStoredFilter(filter) {
    try {
      window.localStorage.setItem(DOWNLOADS_FILTER_KEY, filter);
    } catch (_error) {
      // localStorage puede no estar disponible; el filtro sigue activo en memoria.
    }
  }

  function syncFilterPills() {
    for (const pill of els.filterPills) {
      const active = pill.dataset.filter === state.filter;
      pill.classList.toggle("is-active", active);
      pill.setAttribute("aria-pressed", active ? "true" : "false");
    }
  }

  function normalizeSearchText(value) {
    return String(value || "")
      .toLowerCase()
      .normalize("NFD")
      .replace(/[\u0300-\u036f]/g, "")
      .trim();
  }

  function currentSearchTerms() {
    return normalizeSearchText(state.downloadsSearchQuery).split(/\s+/).filter(Boolean);
  }

  function taskMatchesSearch(task, group, terms) {
    if (!terms || terms.length === 0) {
      return true;
    }
    const parts = [
      task.title,
      task.file_name,
      task.provider,
      task.group_title,
      group && group.title,
      group && group.provider,
    ].filter((part) => typeof part === "string" && part);
    const haystack = normalizeSearchText(parts.join(" "));
    return terms.every((term) => haystack.includes(term));
  }

  function matchesCurrentView(task, group, terms) {
    if (!matchesFilter(task, state.filter)) {
      return false;
    }
    if (
      state.downloadsTypeFilter !== "all" &&
      classifyTaskMediaType(task) !== state.downloadsTypeFilter
    ) {
      return false;
    }
    return taskMatchesSearch(task, group, terms);
  }

  function visibleTaskIdsForCurrentView() {
    const terms = currentSearchTerms();
    const ids = new Set();
    for (const group of state.groups) {
      for (const task of group.tasks) {
        if (matchesCurrentView(task, group, terms)) {
          ids.add(task.id);
        }
      }
    }
    return ids;
  }

  function updateSelectionUi(visibleTaskIds) {
    if (state.uiSuspended) {
      return;
    }
    const visibleIds =
      visibleTaskIds instanceof Set
        ? visibleTaskIds
        : visibleTaskIdsForCurrentView();

    for (const [gid, refs] of state.groupElements.entries()) {
      const group = state.groupIndex.get(gid);
      if (!refs || !group) {
        continue;
      }
      const total = group.tasks.length;
      let selected = 0;
      for (const task of group.tasks) {
        const isSelected = state.selectedTaskIds.has(task.id);
        if (isSelected) {
          selected += 1;
        }
        const taskRefs = state.taskElements.get(task.id);
        if (taskRefs) {
          if (taskRefs.checkbox) {
            taskRefs.checkbox.checked = isSelected;
            taskRefs.checkbox.disabled = state.batchBusy;
          }
          setClass(taskRefs.root, "is-selected", isSelected);
        }
      }
      if (refs.checkbox) {
        refs.checkbox.checked = total > 0 && selected === total;
        refs.checkbox.indeterminate = selected > 0 && selected < total;
        refs.checkbox.disabled = total === 0 || state.batchBusy;
      }
      setClass(refs.root, "is-selected", selected > 0);
    }

    let visibleTotal = 0;
    let visibleSelected = 0;
    for (const id of visibleIds) {
      if (!state.taskIndex.has(id)) {
        continue;
      }
      visibleTotal += 1;
      if (state.selectedTaskIds.has(id)) {
        visibleSelected += 1;
      }
    }
    if (els.selectAllCheckbox) {
      els.selectAllCheckbox.disabled = visibleTotal === 0 || state.batchBusy;
      els.selectAllCheckbox.checked = visibleTotal > 0 && visibleSelected === visibleTotal;
      els.selectAllCheckbox.indeterminate = visibleSelected > 0 && visibleSelected < visibleTotal;
    }

    let pauseable = 0;
    let resumable = 0;
    for (const id of state.selectedTaskIds) {
      const task = state.taskIndex.get(id);
      if (!task) {
        continue;
      }
      const key = statusInfo(task.status).key;
      if (key === "queued" || key === "downloading") {
        pauseable += 1;
      }
      if (key === "paused" || key === "failed") {
        resumable += 1;
      }
    }

    const count = state.selectedTaskIds.size;
    if (els.batchBar) {
      setHidden(els.batchBar, count === 0);
      setText(
        els.batchCount,
        count === 1
          ? t("downloads.batchCountOne", { count })
          : t("downloads.batchCountMany", { count })
      );
      if (els.batchPauseBtn) {
        els.batchPauseBtn.disabled = state.batchBusy || pauseable === 0;
      }
      if (els.batchResumeBtn) {
        els.batchResumeBtn.disabled = state.batchBusy || resumable === 0;
      }
      if (els.batchCancelBtn) {
        els.batchCancelBtn.disabled = state.batchBusy || pauseable === 0;
      }
      if (els.batchDeleteBtn) {
        els.batchDeleteBtn.disabled = state.batchBusy || count === 0;
      }
      if (els.batchClearBtn) {
        els.batchClearBtn.disabled = state.batchBusy || count === 0;
      }
    }
  }

  function filteredTaskEntries() {
    const terms = currentSearchTerms();
    const entries = [];
    for (const group of state.groups) {
      for (const task of group.tasks) {
        if (matchesCurrentView(task, group, terms)) {
          entries.push({ task, group });
        }
      }
    }
    return entries;
  }

  function updateDownloadsPagination(total, from, shown) {
    if (!els.downloadsPagination) {
      return;
    }
    const pageCount = Math.max(1, Math.ceil(total / DOWNLOADS_PAGE_SIZE));
    const show = total > DOWNLOADS_PAGE_SIZE;
    setHidden(els.downloadsPagination, !show);
    if (!show) {
      return;
    }
    const page = state.downloadsPage + 1;
    const to = shown > 0 ? from + shown : from;
    setText(
      els.downloadsPageInfo,
      t("common.paginationInfo", { from: from + 1, to, total, page, pages: pageCount })
    );
    if (els.downloadsPrevPage) {
      els.downloadsPrevPage.disabled = state.downloadsPage <= 0;
    }
    if (els.downloadsNextPage) {
      els.downloadsNextPage.disabled = state.downloadsPage >= pageCount - 1;
    }
  }

  function changeDownloadsPage(delta) {
    const pageCount = Math.max(1, state.downloadsPageCount || 1);
    const next = Math.max(0, Math.min(pageCount - 1, state.downloadsPage + delta));
    if (next === state.downloadsPage) {
      return;
    }
    state.downloadsPage = next;
    applyVisibility();
    if (els.mainBody) {
      els.mainBody.scrollTop = 0;
    }
  }

  function applyVisibility() {
    if (state.uiSuspended) {
      state.queueSyncPending = true;
      return;
    }

    const entries = sortedTaskEntries();
    const totalTasks = entries.length;
    const visibleTaskIds = new Set(entries.map((entry) => entry.task.id));
    const searching = state.downloadsSearchQuery.trim().length > 0;

    const groupMatchCounts = new Map();
    const matchedGroups = new Map();
    const orderedGroups = [];
    for (const entry of entries) {
      groupMatchCounts.set(
        entry.group.id,
        (groupMatchCounts.get(entry.group.id) || 0) + 1
      );
      let bucket = matchedGroups.get(entry.group.id);
      if (!bucket) {
        bucket = { group: entry.group, tasks: [] };
        matchedGroups.set(entry.group.id, bucket);
        orderedGroups.push(entry.group);
      }
      bucket.tasks.push(entry.task);
    }

    // Inicializa el estado colapsado antes de calcular las filas visibles.
    const collapsedState = new Map();
    for (const group of orderedGroups) {
      if (!matchedGroups.has(group.id)) {
        continue;
      }
      if (!state.groupCollapsed.has(group.id)) {
        state.groupCollapsed.set(group.id, group.tasks.length > 3);
      }
      const collapsed =
        searching || group.tasks.length === 1
          ? false
          : Boolean(state.groupCollapsed.get(group.id));
      collapsedState.set(group.id, collapsed);
    }

    // Una descarga individual o un lote colapsado ocupan 1 fila; un lote
    // expandido ocupa su cabecera + una fila por cada tarea hija filtrada.
    const visibleRows = [];
    for (const group of orderedGroups) {
      const bucket = matchedGroups.get(group.id);
      if (!bucket) {
        continue;
      }
      if (group.tasks.length === 1) {
        visibleRows.push({ kind: "single", group, task: bucket.tasks[0] });
        continue;
      }
      visibleRows.push({ kind: "group-header", group });
      if (!collapsedState.get(group.id)) {
        for (const task of bucket.tasks) {
          visibleRows.push({ kind: "task", group, task });
        }
      }
    }

    const totalRows = visibleRows.length;
    const pageCount = Math.max(1, Math.ceil(totalRows / DOWNLOADS_PAGE_SIZE));
    state.downloadsPageCount = pageCount;
    state.downloadsPage = Math.max(0, Math.min(state.downloadsPage, pageCount - 1));
    const pageStart = state.downloadsPage * DOWNLOADS_PAGE_SIZE;
    const pageRows = visibleRows.slice(pageStart, pageStart + DOWNLOADS_PAGE_SIZE);

    const pageGroups = new Map();
    for (const row of pageRows) {
      let bucket = pageGroups.get(row.group.id);
      if (!bucket) {
        bucket = { group: row.group, tasks: [] };
        pageGroups.set(row.group.id, bucket);
      }
      if (row.task) {
        bucket.tasks.push(row.task);
      }
    }
    const pageTaskIds = new Set();
    for (const bucket of pageGroups.values()) {
      for (const task of bucket.tasks) {
        pageTaskIds.add(task.id);
      }
    }

    // Desmonta tareas que salieron de la página actual.
    for (const [taskId, refs] of Array.from(state.taskElements.entries())) {
      if (!pageTaskIds.has(taskId)) {
        releaseThumbnail(refs.thumb);
        refs.root.remove();
        state.taskElements.delete(taskId);
        state.taskSignatures.delete(taskId);
        state.taskStatusKeys.delete(taskId);
      }
    }

    // Desmonta tarjetas de grupos sin filas en la página actual.
    for (const [gid, refs] of Array.from(state.groupElements.entries())) {
      if (!pageGroups.has(gid)) {
        releaseThumbnailsIn(refs.root);
        refs.root.remove();
        state.groupElements.delete(gid);
        state.groupTaskOrder.delete(gid);
        state.groupSignatures.delete(gid);
      }
    }

    for (const { group, tasks } of pageGroups.values()) {
      const refs = ensureGroupElement(group);
      if (!refs) {
        continue;
      }
      const single = group.tasks.length === 1;
      const collapsed = Boolean(collapsedState.get(group.id));
      setClass(refs.root, "is-single", single);

      const nextTaskIds = tasks.map((task) => task.id);
      for (const task of tasks) {
        let taskRefs = state.taskElements.get(task.id);
        if (!taskRefs) {
          taskRefs = ensureTaskElement(task, refs);
          if (taskRefs) {
            syncTaskStatic(taskRefs, task);
          }
        } else if (taskRefs.root.parentElement !== refs.taskList) {
          refs.taskList.appendChild(taskRefs.root);
        }
        if (
          taskRefs &&
          state.taskSignatures.get(task.id) !== taskVisualSignature(task)
        ) {
          applyTaskToElement(task);
        }
      }

      const previousTaskIds = state.groupTaskOrder.get(group.id);
      const taskOrderChanged =
        !previousTaskIds ||
        previousTaskIds.length !== nextTaskIds.length ||
        previousTaskIds.some((id, index) => id !== nextTaskIds[index]);
      if (taskOrderChanged) {
        const desiredTaskNodes = tasks
          .map((task) => state.taskElements.get(task.id))
          .filter(Boolean)
          .map((taskRefs) => taskRefs.root);
        syncChildOrder(refs.taskList, desiredTaskNodes);
        state.groupTaskOrder.set(group.id, nextTaskIds);
      }

      setHidden(refs.taskList, collapsed);
      setAttr(refs.toggleBtn, "aria-expanded", collapsed ? "false" : "true");
      setText(
        refs.toggleLabel,
        collapsed ? t("downloads.groupToggleExpand") : t("downloads.groupToggleCollapse")
      );
      const matchingCount = groupMatchCounts.get(group.id) || tasks.length || group.tasks.length;
      setAttr(
        refs.toggleBtn,
        "title",
        collapsed
          ? matchingCount === 1
            ? t("downloads.groupToggleTitleShowOne", { count: matchingCount })
            : t("downloads.groupToggleTitleShowMany", { count: matchingCount })
          : t("downloads.groupToggleTitleHide")
      );
      updateGroupCard(group.id);
    }

    const pageGroupIds = Array.from(pageGroups.keys());
    const previousGroupIds = state.renderedGroupOrder || [];
    const groupOrderChanged =
      previousGroupIds.length !== pageGroupIds.length ||
      previousGroupIds.some((id, index) => id !== pageGroupIds[index]);
    if (groupOrderChanged) {
      const desiredGroupRoots = pageGroupIds
        .map((group) => state.groupElements.get(group))
        .filter(Boolean)
        .map((refs) => refs.root);
      syncChildOrder(els.groupList, desiredGroupRoots);
      state.renderedGroupOrder = pageGroupIds;
    }

    // La selección solo conserva tareas visibles con el filtro/búsqueda actual.
    for (const id of Array.from(state.selectedTaskIds)) {
      if (!visibleTaskIds.has(id)) {
        state.selectedTaskIds.delete(id);
      }
    }

    const showEmpty = totalTasks === 0;
    setHidden(els.emptyState, !showEmpty);
    setHidden(els.groupList, showEmpty);
    if (showEmpty) {
      const hasTasks = state.tasks.length > 0;
      const query = state.downloadsSearchQuery.trim();
      if (hasTasks && query) {
        setText(els.emptyTitle, t("downloads.searchEmptyTitle"));
        setText(els.emptyText, t("downloads.searchEmptyText", { query }));
      } else {
        const meta = hasTasks ? FILTERS[state.filter] || FILTERS.all : FILTERS.all;
        setText(els.emptyTitle, t(meta.emptyTitleKey));
        setText(els.emptyText, t(meta.emptyTextKey));
      }
    }

    updateDownloadsPagination(totalRows, pageStart, pageRows.length);
    updateSelectionUi(visibleTaskIds);
    updateDragHandleState();
  }

  function setFilter(filter) {
    if (!hasOwn(FILTERS, filter)) {
      return;
    }
    state.filter = filter;
    state.downloadsPage = 0;
    persistStoredFilter(filter);
    syncFilterPills();
    applyVisibility();
  }

  function setGroupSelection(groupId, checked) {
    const group = state.groupIndex.get(groupId);
    if (!group) {
      return;
    }
    for (const task of group.tasks) {
      if (checked) {
        state.selectedTaskIds.add(task.id);
      } else {
        state.selectedTaskIds.delete(task.id);
      }
    }
    updateSelectionUi();
  }

  function setTaskSelection(taskId, checked) {
    if (!state.taskIndex.has(taskId)) {
      return;
    }
    if (checked) {
      state.selectedTaskIds.add(taskId);
    } else {
      state.selectedTaskIds.delete(taskId);
    }
    updateSelectionUi();
  }

  function handleSelectAllChange() {
    const checked = Boolean(els.selectAllCheckbox && els.selectAllCheckbox.checked);
    const visibleIds = visibleTaskIdsForCurrentView();
    for (const id of visibleIds) {
      if (checked) {
        state.selectedTaskIds.add(id);
      } else {
        state.selectedTaskIds.delete(id);
      }
    }
    updateSelectionUi(visibleIds);
  }

  function clearSelection() {
    if (state.batchBusy) {
      return;
    }
    state.selectedTaskIds.clear();
    updateSelectionUi();
  }

  function handleSearchInput() {
    state.downloadsSearchQuery = els.queueSearchInput ? els.queueSearchInput.value : "";
    state.downloadsPage = 0;
    if (els.queueSearchClear) {
      els.queueSearchClear.hidden = state.downloadsSearchQuery.length === 0;
    }
    applyVisibility();
  }

  function handleClearSearch() {
    if (els.queueSearchInput) {
      els.queueSearchInput.value = "";
      els.queueSearchInput.focus();
    }
    handleSearchInput();
  }

  function toggleGroup(groupId) {
    if (!state.groupIndex.has(groupId)) {
      return;
    }
    state.groupCollapsed.set(groupId, !state.groupCollapsed.get(groupId));
    applyVisibility();
  }

  async function handleOpenGroup(groupId) {
    const group = state.groupIndex.get(groupId);
    if (!group || !group.dir) {
      showToast(t("toast.batchFolderUnavailable"), "info");
      return;
    }
    try {
      await invoke("open_folder", { path: group.dir });
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  function handleRemoveGroup(groupId) {
    if (state.removingGroups.has(groupId) || !state.groupIndex.has(groupId)) {
      return;
    }
    openDeleteModal({ kind: "group", groupId });
  }

  function openDeleteModal(target) {
    if (!els.deleteModal || !target || state.deleteBusy) {
      return;
    }
    if (target.kind === "group") {
      const group = state.groupIndex.get(target.groupId);
      if (!group) {
        return;
      }
      state.deleteTarget = { kind: "group", groupId: target.groupId };
    } else if (target.kind === "tasks") {
      const ids = Array.isArray(target.ids)
        ? target.ids.filter((id) => state.taskIndex.has(id))
        : [];
      if (ids.length === 0) {
        return;
      }
      state.deleteTarget = { kind: "tasks", ids };
    } else {
      return;
    }

    const pending = state.deleteTarget;
    let summary = "";
    if (pending.kind === "group") {
      const group = state.groupIndex.get(pending.groupId);
      const count = group ? group.tasks.length : 0;
      const title = group ? group.title : "";
      if (count === 0) {
        summary = t("downloads.deleteSummaryGroupZero", { title });
      } else if (count === 1) {
        summary = t("downloads.deleteSummaryGroupOne", { title });
      } else {
        summary = t("downloads.deleteSummaryGroup", { title, count });
      }
    } else {
      const count = pending.ids.length;
      summary =
        count === 1
          ? t("downloads.deleteSummaryTaskOne")
          : t("downloads.deleteSummaryTaskMany", { count });
    }
    setText(els.deleteModalSummary, summary);
    if (els.deleteFromDiskCheckbox) {
      els.deleteFromDiskCheckbox.checked = false;
    }
    if (els.deleteConfirmBtn) {
      els.deleteConfirmBtn.disabled = false;
    }
    els.deleteModal.hidden = false;
    window.requestAnimationFrame(() => {
      if (els.deleteCancelBtn) {
        els.deleteCancelBtn.focus();
      }
    });
  }

  function closeDeleteModal() {
    if (state.deleteBusy) {
      return;
    }
    if (els.deleteModal) {
      els.deleteModal.hidden = true;
    }
    state.deleteTarget = null;
  }

  async function handleConfirmDelete() {
    if (state.deleteBusy || !state.deleteTarget) {
      return;
    }
    const pending = state.deleteTarget;
    const deleteFromDisk = Boolean(
      els.deleteFromDiskCheckbox && els.deleteFromDiskCheckbox.checked
    );
    const diskSuffix = deleteFromDisk ? t("toast.deleteDiskSuffix") : "";

    if (pending.kind === "group") {
      const group = state.groupIndex.get(pending.groupId);
      if (!group) {
        closeDeleteModal();
        return;
      }
      state.deleteBusy = true;
      state.removingGroups.add(pending.groupId);
      updateGroupCard(pending.groupId);
      if (els.deleteConfirmBtn) {
        els.deleteConfirmBtn.disabled = true;
      }
      try {
        await invoke("remove_group", {
          groupId: pending.groupId,
          deleteFromDisk,
        });
        const count = group.tasks.length;
        els.deleteModal.hidden = true;
        state.deleteTarget = null;
        showToast(
          (count === 1
            ? t("toast.deleteGroupOne")
            : t("toast.deleteGroupMany", { count })) + diskSuffix,
          "success"
        );
      } catch (error) {
        showToast(normalizeError(error), "error");
        await resyncRuntimeState();
      } finally {
        state.deleteBusy = false;
        state.removingGroups.delete(pending.groupId);
        updateGroupCard(pending.groupId);
        if (els.deleteConfirmBtn) {
          els.deleteConfirmBtn.disabled = false;
        }
        updateSelectionUi();
      }
      return;
    }

    const ids = pending.ids.slice();
    state.deleteBusy = true;
    if (els.deleteConfirmBtn) {
      els.deleteConfirmBtn.disabled = true;
    }
    try {
      const result = await invoke("remove_tasks", { ids, deleteFromDisk });
      const removed = Number(result) || ids.length;
      for (const id of ids) {
        state.selectedTaskIds.delete(id);
      }
      els.deleteModal.hidden = true;
      state.deleteTarget = null;
      showToast(
        (removed === 1
          ? t("toast.deleteTaskOne")
          : t("toast.deleteTaskMany", { count: removed })) + diskSuffix,
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.deleteBusy = false;
      if (els.deleteConfirmBtn) {
        els.deleteConfirmBtn.disabled = false;
      }
      updateSelectionUi();
    }
  }

  async function handleBatchPause() {
    if (state.batchBusy) {
      return;
    }
    const ids = Array.from(state.selectedTaskIds).filter((id) => {
      const task = state.taskIndex.get(id);
      if (!task) {
        return false;
      }
      const key = statusInfo(task.status).key;
      return key === "queued" || key === "downloading";
    });
    if (ids.length === 0) {
      showToast(t("toast.noActiveSelected"), "info");
      return;
    }
    state.batchBusy = true;
    updateSelectionUi();
    try {
      const tasks = await invoke("pause_tasks", { ids });
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
      }
      syncQueueView();
      updateQueueSummary();
      showToast(
        ids.length === 1
          ? t("toast.pausedOne")
          : t("toast.pausedMany", { count: ids.length }),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.batchBusy = false;
      updateSelectionUi();
      updateControls();
    }
  }

  async function handleBatchResume() {
    if (state.batchBusy) {
      return;
    }
    const ids = Array.from(state.selectedTaskIds).filter((id) => {
      const task = state.taskIndex.get(id);
      if (!task) {
        return false;
      }
      const key = statusInfo(task.status).key;
      return key === "paused" || key === "failed";
    });
    if (ids.length === 0) {
      showToast(t("toast.noPausedFailedSelected"), "info");
      return;
    }
    state.batchBusy = true;
    updateSelectionUi();
    try {
      const tasks = await invoke("resume_tasks", { ids });
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
      }
      state.control = "running";
      syncQueueView();
      updateQueueSummary();
      showToast(
        ids.length === 1
          ? t("toast.resumedOne")
          : t("toast.resumedMany", { count: ids.length }),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.batchBusy = false;
      updateSelectionUi();
      updateControls();
    }
  }

  async function handleBatchCancel() {
    if (state.batchBusy) {
      return;
    }
    const ids = Array.from(state.selectedTaskIds).filter((id) => {
      const task = state.taskIndex.get(id);
      if (!task) {
        return false;
      }
      const key = statusInfo(task.status).key;
      return key === "queued" || key === "downloading";
    });
    if (ids.length === 0) {
      showToast(t("toast.noActiveSelected"), "info");
      return;
    }
    state.batchBusy = true;
    updateSelectionUi();
    try {
      const tasks = await invoke("cancel_tasks", { ids });
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
      }
      syncQueueView();
      updateQueueSummary();
      showToast(
        ids.length === 1
          ? t("toast.cancelledOne")
          : t("toast.cancelledMany", { count: ids.length }),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.batchBusy = false;
      updateSelectionUi();
      updateControls();
    }
  }

  function handleBatchDelete() {
    if (state.selectedTaskIds.size === 0) {
      return;
    }
    openDeleteModal({ kind: "tasks", ids: Array.from(state.selectedTaskIds) });
  }

  function updateFilterCounts() {
    if (state.uiSuspended) {
      return;
    }
    const counts = { all: state.tasks.length, active: 0, completed: 0, failed: 0 };
    for (const task of state.tasks) {
      const key = statusInfo(task.status).key;
      if (isActiveStatus(key)) {
        counts.active += 1;
      } else if (key === "completed") {
        counts.completed += 1;
      } else if (key === "failed") {
        counts.failed += 1;
      }
    }
    for (const [key, value] of Object.entries(counts)) {
      const counter = els.filterCounts.get(key);
      if (counter) {
        counter.textContent = String(value);
      }
    }
  }

  function updateDashboard() {
    if (state.uiSuspended) {
      state.dashboardDirty = true;
      return;
    }
    if (!els.kpiProgressValue) {
      return;
    }
    const total = state.tasks.length;
    const counts = countTasks();
    const completed = counts.completed;
    const percent = total > 0 ? Math.round((completed / total) * 100) : 0;
    const percentText = percent + "%";
    const countText = t("dashboard.countCompleted", { done: completed, total });

    setText(els.kpiProgressValue, percentText);
    setText(els.kpiProgressCount, countText);
    setBarScale(els.kpiProgressFill, percent / 100);
    setAttr(els.kpiProgressBar, "aria-valuenow", String(percent));

    if (els.dashProgressValue) {
      setText(els.dashProgressValue, percentText);
      setText(els.dashProgressCount, countText);
      setBarScale(els.dashProgressFill, percent / 100);
      setAttr(els.dashProgressBar, "aria-valuenow", String(percent));
      setText(els.dashStatCompleted, String(completed));
      setText(els.dashStatActive, String(counts.queued + counts.downloading));
      setText(els.dashStatPaused, String(counts.paused));
      setText(els.dashStatFailed, String(counts.failed));
    }

    // Velocidad y ETA globales: provienen de metrics-updated y se conservan
    // mientras el motor siga Running con tareas pendientes.
    const pendingCount = counts.queued + counts.downloading + counts.paused;
    const runningWithPending = state.control === "running" && pendingCount > 0;
    if (!runningWithPending) {
      resetMetrics();
    }
    const metrics = state.metrics;
    const speed = runningWithPending ? Math.max(0, metrics.lastSpeedBps) : 0;
    const etaSeconds = runningWithPending
      ? metrics.etaSeconds !== null
        ? metrics.etaSeconds
        : metrics.lastEtaSeconds
      : null;

    let kpiEtaText = t("dashboard.noActiveDownloads");
    let speedDetail =
      total > 0 ? t("dashboard.waitingForDownloads") : t("dashboard.noActivity");
    if (runningWithPending) {
      if (etaSeconds !== null && Number.isFinite(etaSeconds)) {
        kpiEtaText = formatEta(etaSeconds);
        speedDetail = t("dashboard.globalPace");
      } else {
        kpiEtaText = t("dashboard.downloadingBatch");
        speedDetail = t("dashboard.downloadingBatch");
      }
    }

    const speedText = formatSpeed(Math.round(speed));
    setText(els.kpiSpeedValue, speedText);
    setText(els.kpiEtaValue, kpiEtaText);
    setText(els.kpiSpeedDetail, speedDetail);

    if (els.statusSpeed) {
      setText(els.statusSpeed, speedText);
    }
    if (els.statusEta) {
      setText(els.statusEta, runningWithPending ? kpiEtaText : "—");
    }
    if (els.statusProgress) {
      setText(els.statusProgress, percent + "% · " + completed + " / " + total);
    }
    if (els.statusProgressFill) {
      setBarScale(els.statusProgressFill, percent / 100);
    }

    // Total descargado (completados + progreso parcial).
    let totalBytes = 0;
    let completedCount = 0;
    let progressCount = 0;
    for (const task of state.tasks) {
      const key = statusInfo(task.status).key;
      const downloaded = finiteNumber(task.downloaded_bytes);
      if (key === "completed") {
        totalBytes += downloaded || finiteNumber(task.total_bytes);
        completedCount += 1;
      } else if (downloaded > 0) {
        totalBytes += downloaded;
        if (key === "downloading" || key === "paused") {
          progressCount += 1;
        }
      }
    }
    setText(els.kpiTotalValue, formatDataSize(totalBytes));
    setText(
      els.kpiTotalDetail,
      completedCount === 1
        ? t("dashboard.totalDetailOne", { completed: completedCount, progress: progressCount })
        : t("dashboard.totalDetailMany", { completed: completedCount, progress: progressCount })
    );

    // Resumen por plataforma y fallidas.
    const platforms = new Map();
    for (const task of state.tasks) {
      const provider =
        typeof task.provider === "string" && task.provider.trim()
          ? task.provider.trim()
          : t("common.providerOthers");
      platforms.set(provider, (platforms.get(provider) || 0) + 1);
    }
    if (platforms.size === 0) {
      setText(els.kpiPlatformsValue, t("dashboard.noTasks"));
    } else {
      const parts = Array.from(platforms.entries())
        .sort(
          (left, right) =>
            right[1] - left[1] ||
            left[0].localeCompare(right[0], activeLocale() === "en" ? "en" : "es")
        )
        .map(([name, count]) => name + ": " + count);
      setText(els.kpiPlatformsValue, parts.join(" · "));
    }

    const failed = counts.failed;
    setText(
      els.kpiFailedValue,
      failed > 0
        ? failed === 1
          ? t("dashboard.failedRetryOne")
          : t("dashboard.failedRetryMany", { count: failed })
        : t("dashboard.noFailed")
    );
    setClass(els.kpiFailedValue, "is-warning", failed > 0);
    setClass(
      els.kpiFailedValue,
      "is-success",
      failed === 0 && total > 0 && completed === total
    );
  }

  function applyTaskDeltaEvent(payload) {
    const incoming = Array.isArray(payload)
      ? payload
      : payload && typeof payload === "object" && Array.isArray(payload.tasks)
        ? payload.tasks
        : [];
    if (incoming.length === 0) {
      return;
    }
    let needsResync = false;
    const changedIds = [];
    const changedGroups = new Set();
    for (const raw of incoming) {
      if (!isTaskLike(raw)) {
        continue;
      }
      const existing = state.taskIndex.get(raw.id);
      if (!existing) {
        needsResync = true;
        continue;
      }
      const previousGroupId = taskGroupId(existing);
      const previousPriority = existing.priority;
      const previousOrder = existing.queue_order;
      const wasLibraryCompleted = isCompletedLibraryTask(existing);
      Object.assign(existing, raw);
      if (isCompletedLibraryTask(existing) !== wasLibraryCompleted) {
        handleLibraryCompletionChanged();
      }
      const nextGroupId = taskGroupId(existing);
      if (previousGroupId !== nextGroupId) {
        needsResync = true;
        continue;
      }
      if (previousPriority !== existing.priority || previousOrder !== existing.queue_order) {
        state.queueSyncPending = true;
      }
      if (statusInfo(existing.status).key !== "downloading") {
        state.taskSpeeds.delete(existing.id);
      }
      changedIds.push(existing.id);
      changedGroups.add(nextGroupId);
    }
    if (needsResync) {
      void resyncRuntimeState();
      return;
    }
    for (const id of changedIds) {
      state.pendingProgressTasks.add(id);
    }
    for (const groupId of changedGroups) {
      state.pendingProgressGroups.add(groupId);
    }
    if (changedIds.length > 0 || changedGroups.size > 0) {
      scheduleVisualFlush();
    }
  }

  function applyProgressEvent(payload) {
    if (!payload || typeof payload.task_id !== "string") {
      return;
    }
    const task = state.taskIndex.get(payload.task_id);
    if (!task) {
      return;
    }

    const currentKey = statusInfo(task.status).key;
    const incomingKey = statusInfo(payload.status).key;
    const currentTerminal = currentKey === "completed" || currentKey === "failed";
    const incomingEarlier =
      incomingKey === "downloading" || incomingKey === "queued" || incomingKey === "paused";
    if (currentTerminal && incomingEarlier) {
      return;
    }
    const wasLibraryCompleted = isCompletedLibraryTask(task);

    if (typeof payload.downloaded_bytes === "number" && Number.isFinite(payload.downloaded_bytes)) {
      task.downloaded_bytes = payload.downloaded_bytes;
    }
    if (hasOwn(payload, "total_bytes")) {
      task.total_bytes =
        typeof payload.total_bytes === "number" && Number.isFinite(payload.total_bytes)
          ? payload.total_bytes
          : null;
    }
    if (payload.status !== undefined && payload.status !== null) {
      task.status = payload.status;
    }
    if (hasOwn(payload, "error")) {
      task.error = typeof payload.error === "string" ? payload.error : null;
    }
    if (isCompletedLibraryTask(task) !== wasLibraryCompleted) {
      handleLibraryCompletionChanged();
    }

    const newKey = statusInfo(task.status).key;
    if (newKey === "downloading") {
      const speed =
        typeof payload.speed_bps === "number" && Number.isFinite(payload.speed_bps)
          ? Math.max(0, payload.speed_bps)
          : 0;
      if (speed > 0) {
        state.taskSpeeds.set(task.id, speed);
      } else {
        state.taskSpeeds.delete(task.id);
      }
    } else {
      state.taskSpeeds.delete(task.id);
    }

    // No tocar el DOM aquí: se agrupan varios eventos en un solo frame.
    state.pendingProgressTasks.add(task.id);
    state.pendingProgressGroups.add(taskGroupId(task));
    scheduleVisualFlush();
  }

  function scheduleVisualFlush() {
    if (state.uiSuspended) {
      return;
    }
    if (state.visualFrame !== null) {
      return;
    }
    state.visualFrame = window.requestAnimationFrame(flushVisualUpdates);
  }

  function flushVisualUpdates() {
    if (state.uiSuspended) {
      return;
    }
    state.visualFrame = null;
    const hadQueueSync = state.queueSyncPending;
    state.queueSyncPending = false;
    const pendingTasks = Array.from(state.pendingProgressTasks);
    const pendingGroups = Array.from(state.pendingProgressGroups);
    state.pendingProgressTasks.clear();
    state.pendingProgressGroups.clear();

    if (hadQueueSync) {
      // La sincronización incremental aplica todos los cambios acumulados.
      syncQueueView();
      return;
    }
    if (pendingTasks.length === 0 && pendingGroups.length === 0) {
      return;
    }

    let statusChanged = false;
    for (const taskId of pendingTasks) {
      const task = state.taskIndex.get(taskId);
      if (!task) {
        continue;
      }
      const previousKey = state.taskStatusKeys.get(taskId);
      const newKey = statusInfo(task.status).key;
      if (state.taskElements.has(taskId)) {
        if (state.taskSignatures.get(taskId) !== taskVisualSignature(task)) {
          applyTaskToElement(task);
        }
      } else {
        state.taskStatusKeys.set(taskId, newKey);
      }
      if (previousKey !== newKey) {
        statusChanged = true;
      }
    }
    for (const groupId of pendingGroups) {
      updateGroupCard(groupId);
    }
    updateDashboard();
    if (statusChanged) {
      applyVisibility();
      updateQueueSummary();
      updateFilterCounts();
      updateControls();
      refreshLibraryIfChanged();
    }
  }

  function updateQueueSummary() {
    if (state.uiSuspended) {
      return;
    }
    const total = state.tasks.length;
    if (els.navDownloadsCount) {
      els.navDownloadsCount.textContent = String(total);
      els.navDownloadsCount.hidden = total === 0;
    }
    if (total === 0) {
      els.queueSummary.textContent = t("downloads.summaryInitial");
      return;
    }

    const counts = countTasks();
    const active = counts.queued + counts.downloading + counts.paused;
    const parts = [
      total === 1
        ? t("downloads.summaryTotalOne")
        : t("downloads.summaryTotalMany", { count: total }),
    ];
    if (active > 0) {
      parts.push(
        active === 1
          ? t("downloads.summaryPendingOne")
          : t("downloads.summaryPendingMany", { count: active })
      );
    }
    if (counts.completed > 0) {
      parts.push(
        counts.completed === 1
          ? t("downloads.summaryCompletedOne")
          : t("downloads.summaryCompletedMany", { count: counts.completed })
      );
    }
    if (counts.failed > 0) {
      parts.push(
        counts.failed === 1
          ? t("downloads.summaryFailedOne")
          : t("downloads.summaryFailedMany", { count: counts.failed })
      );
    }
    els.queueSummary.textContent = parts.join(" · ");
  }

  function updateControls() {
    if (state.uiSuspended) {
      return;
    }
    const counts = countTasks();
    const paused = state.control === "paused" || state.control === "stopped";

    els.pauseBtn.disabled = state.queueBusy || state.control === "stopped";
    els.pauseBtn.classList.toggle("is-resume", paused);
    els.pauseBtn.title = paused
      ? t("common.resumeQueueTitle")
      : t("common.pauseQueueTitle");
    els.pauseLabel.textContent = paused
      ? t("downloads.batchResume")
      : t("downloads.batchPause");
    els.pauseIcon.hidden = paused;
    els.resumeIcon.hidden = !paused;

    els.retryBtn.disabled = state.queueBusy || counts.failed === 0;
    els.clearBtn.disabled = state.queueBusy || counts.completed === 0;
    if (els.stopBtn) {
      const pendingActive = counts.queued + counts.downloading;
      els.stopBtn.disabled =
        state.queueBusy || pendingActive === 0 || state.control === "stopped";
    }

    const engineKey =
      state.control === "running" ? "running" : state.control === "paused" ? "paused" : "stopped";
    els.statusEngine.classList.remove("is-running", "is-paused", "is-stopped");
    els.statusEngine.classList.add("is-" + engineKey);
    els.statusEngineLabel.textContent =
      engineKey === "running"
        ? t("common.engineActive")
        : engineKey === "paused"
          ? t("common.enginePaused")
          : t("common.engineStopped");

    updateAddButton();
    updateConfigControls();
    updateAboutUi();
  }

  /* ---------------------------------------------------------------------
     Acciones de cola
     --------------------------------------------------------------------- */

  async function resyncRuntimeState() {
    try {
      const snapshot = await invoke("get_initial_state");
      if (!snapshot || typeof snapshot !== "object") {
        return;
      }
      state.tasks = Array.isArray(snapshot.tasks) ? snapshot.tasks.filter(isTaskLike) : [];
      state.control = normalizeControl(snapshot.control);
      syncQueueView();
      updateQueueSummary();
    } catch (_error) {
      // Si tampoco se puede consultar el estado, se conserva el último conocido.
    }
  }

  async function handlePauseResume() {
    if (state.queueBusy) {
      return;
    }

    const resuming = state.control === "paused" || state.control === "stopped";
    state.queueBusy = true;
    updateControls();

    try {
      const tasks = await invoke(resuming ? "resume_queue" : "pause_queue");
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
      }
      state.control = resuming ? "running" : "paused";
      syncQueueView();
      showToast(
        resuming ? t("toast.queueResumed") : t("toast.queuePaused"),
        "success"
      );
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.queueBusy = false;
      updateControls();
    }
  }

  async function handleStopQueue() {
    if (state.queueBusy) {
      return;
    }

    state.queueBusy = true;
    updateControls();
    try {
      const tasks = await invoke("stop_queue");
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
      }
      state.control = "paused";
      syncQueueView();
      updateQueueSummary();
      showToast(t("toast.stopped"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.queueBusy = false;
      updateControls();
    }
  }

  async function handleRetryFailed() {
    if (state.queueBusy) {
      return;
    }

    state.queueBusy = true;
    updateControls();
    try {
      const tasks = await invoke("retry_failed");
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
        syncQueueView();
      }
      updateQueueSummary();
      showToast(t("toast.retryDone"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.queueBusy = false;
      updateControls();
    }
  }

  async function handleClearCompleted() {
    if (state.queueBusy) {
      return;
    }

    state.queueBusy = true;
    updateControls();
    try {
      const tasks = await invoke("clear_completed");
      if (Array.isArray(tasks)) {
        state.tasks = tasks.filter(isTaskLike);
        syncQueueView();
      }
      updateQueueSummary();
      showToast(t("toast.completedCleared"), "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
      await resyncRuntimeState();
    } finally {
      state.queueBusy = false;
      updateControls();
    }
  }

  /* ---------------------------------------------------------------------
     Registro de actividad
     --------------------------------------------------------------------- */

  function normalizeLogLevel(level) {
    const raw = typeof level === "string" ? level : "info";
    return hasOwn(LOG_LEVELS, raw) ? raw : "info";
  }

  function appendLogEntryToDom(payload) {
    const level = normalizeLogLevel(payload.level);
    const fragment = els.logTemplate.content.cloneNode(true);
    const entry = fragment.querySelector(".log-entry");
    if (entry) {
      entry.className = "log-entry log-" + level;
      entry.querySelector(".log-time").textContent = formatClock(payload.timestamp);
      entry.querySelector(".log-level").textContent =
        level === "warn" ? t("common.logWarn") : LOG_LEVELS[level];
      entry.querySelector(".log-message").textContent = payload.message;

      const nearBottom = isNearBottom(els.logList);
      els.logList.appendChild(fragment);
      while (els.logList.childElementCount > MAX_LOGS) {
        if (els.logList.firstElementChild) {
          els.logList.firstElementChild.remove();
        } else {
          break;
        }
      }
      updateLogMeta();
      if (nearBottom && state.activeView === "log") {
        scrollLogsToBottom();
      }
    } else {
      updateLogMeta();
    }
  }

  function flushPendingLogs() {
    if (state.pendingLogEntries.length === 0) {
      return;
    }
    const pending = state.pendingLogEntries.splice(0);
    for (const entry of pending) {
      appendLogEntryToDom(entry);
    }
  }

  function appendLog(payload) {
    if (!payload || typeof payload.message !== "string") {
      return;
    }
    const level = normalizeLogLevel(payload.level);
    const entry = {
      level,
      message: payload.message,
      timestamp: payload.timestamp,
    };
    state.recentLogs.push(entry);
    if (state.recentLogs.length > 24) {
      state.recentLogs.splice(0, state.recentLogs.length - 24);
    }
    if (state.uiSuspended) {
      state.pendingLogEntries.push(entry);
      if (state.pendingLogEntries.length > MAX_LOGS) {
        state.pendingLogEntries.splice(
          0,
          state.pendingLogEntries.length - MAX_LOGS
        );
      }
      return;
    }
    appendLogEntryToDom(entry);
    updateDashboardRecent();
  }

  function handleClearLog() {
    els.logList.replaceChildren();
    state.recentLogs = [];
    state.pendingLogEntries = [];
    updateLogMeta();
    updateDashboardRecent();
  }

  function updateLogMeta() {
    if (state.uiSuspended) {
      return;
    }
    const count = els.logList.childElementCount;
    els.logCount.textContent = String(count);
    els.logEmpty.hidden = count > 0;
    els.clearLogBtn.disabled = count === 0;
    if (els.navLogCount) {
      els.navLogCount.textContent = String(count);
      els.navLogCount.hidden = count === 0;
    }
  }

  function updateDashboardRecent() {
    if (state.uiSuspended || !els.dashboardRecent) {
      return;
    }
    const container = els.dashboardRecent;
    container.replaceChildren();
    const entries = state.recentLogs.slice(-6).reverse();
    if (entries.length === 0) {
      const empty = document.createElement("p");
      empty.className = "recent-empty";
      empty.textContent = t("dashboard.noRecentActivity");
      container.appendChild(empty);
      return;
    }
    for (const entry of entries) {
      const item = document.createElement("div");
      item.className = "recent-item recent-" + entry.level;

      const dot = document.createElement("span");
      dot.className = "recent-dot";
      dot.setAttribute("aria-hidden", "true");

      const time = document.createElement("span");
      time.className = "recent-time";
      time.textContent = formatClock(entry.timestamp);

      const message = document.createElement("span");
      message.className = "recent-message";
      message.textContent = entry.message;
      message.title = entry.message;

      item.append(dot, time, message);
      container.appendChild(item);
    }
  }

  function isNearBottom(element) {
    return element.scrollHeight - element.scrollTop - element.clientHeight < 36;
  }

  function scrollLogsToBottom() {
    els.logList.scrollTop = els.logList.scrollHeight;
  }

  /* ---------------------------------------------------------------------
     Toasts y utilidades
     --------------------------------------------------------------------- */

  function showFatal(message) {
    els.fatalMessage.textContent = String(message || t("common.unknownErrorPeriod"));
    els.fatalBanner.hidden = false;
  }

  function showToast(message, tone) {
    const kind = TOAST_TONES.includes(tone) ? tone : "info";
    const toast = document.createElement("div");
    toast.className = `toast toast-${kind}`;
    toast.setAttribute("role", kind === "error" ? "alert" : "status");

    const dot = document.createElement("span");
    dot.className = "toast-dot";
    dot.setAttribute("aria-hidden", "true");

    const text = document.createElement("p");
    text.className = "toast-text";
    text.textContent = String(message || "");

    const close = document.createElement("button");
    close.type = "button";
    close.className = "toast-close";
    close.setAttribute("aria-label", t("common.closeToast"));
    close.textContent = "×";
    close.addEventListener("click", () => removeToast(toast));

    toast.append(dot, text, close);
    while (els.toastStack.childElementCount >= 4) {
      if (els.toastStack.firstElementChild) {
        els.toastStack.firstElementChild.remove();
      } else {
        break;
      }
    }
    els.toastStack.appendChild(toast);

    window.setTimeout(() => removeToast(toast), kind === "error" ? 6500 : 4200);
  }

  function removeToast(toast) {
    if (!toast || !toast.isConnected || toast.classList.contains("is-leaving")) {
      return;
    }
    toast.classList.add("is-leaving");
    window.setTimeout(() => {
      if (toast.isConnected) {
        toast.remove();
      }
    }, 160);
  }

  function localizeErrorMessage(raw, fallback) {
    const message = typeof raw === "string" ? raw.trim() : "";
    if (!message) {
      return fallback;
    }
    if (message.includes("ERR_SEARCH_QUERY")) {
      return t("errors.searchQueryRequired");
    }
    if (message.includes("ERR_SEARCH_SOURCE")) {
      return t("errors.searchSourceInvalid");
    }
    if (message.includes("ERR_SEARCH_FAILED")) {
      return t("errors.searchFailed");
    }
    if (message.includes("ERR_DRM_UNSUPPORTED")) {
      return t("errors.drmUnsupported");
    }
    if (message.includes("ERR_AUDIO_HTTPS_REQUIRED")) {
      return t("errors.audioHttpsRequired");
    }
    if (message.includes("ERR_MEGA_KEY_REQUIRED")) {
      return t("errors.megaKeyRequired");
    }
    if (message.includes("ERR_MEGA_NOT_FOUND")) {
      return t("errors.megaNotFound");
    }
    if (message.includes("ERR_MEGA_BLOCKED")) {
      return t("errors.megaBlocked");
    }
    if (message.includes("ERR_MEGA_QUOTA")) {
      return t("errors.megaQuota");
    }
    if (message.includes("ERR_MEGA_API")) {
      return t("errors.megaApi");
    }
    if (message === "ERR_UNSUPPORTED_URL" || message.includes("ERR_UNSUPPORTED_URL")) {
      return t("errors.unsupportedUrl");
    }
    return message;
  }

  function normalizeError(error) {
    const fallback = t("common.unexpectedError");
    if (typeof error === "string") {
      return localizeErrorMessage(error, fallback);
    }
    if (error && typeof error.message === "string") {
      return localizeErrorMessage(error.message, fallback);
    }
    try {
      const text = JSON.stringify(error);
      return text && text !== "{}" ? localizeErrorMessage(text, fallback) : fallback;
    } catch (_error) {
      return fallback;
    }
  }

  function finiteNumber(value) {
    return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
  }

  function formatBytes(bytes) {
    const value = finiteNumber(bytes);
    if (value <= 0) {
      return "0 B";
    }
    const units = ["B", "KB", "MB", "GB", "TB"];
    const index = Math.min(Math.floor(Math.log(value) / Math.log(1024)), units.length - 1);
    const scaled = value / Math.pow(1024, index);
    try {
      return `${scaled.toLocaleString(activeLocale() === "en" ? "en-US" : "es-ES", { maximumFractionDigits: index === 0 ? 0 : 1 })} ${units[index]}`;
    } catch (_error) {
      return `${scaled.toFixed(index === 0 ? 0 : 1)} ${units[index]}`;
    }
  }

  function formatClock(timestamp) {
    let date;
    if (typeof timestamp === "number" && Number.isFinite(timestamp) && timestamp > 0) {
      date = new Date(timestamp * 1000);
    } else {
      date = new Date();
    }
    try {
      return date.toLocaleTimeString(activeLocale() === "en" ? "en-US" : "es-ES", {
        hour12: false,
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
      });
    } catch (_error) {
      return date.toTimeString().slice(0, 8);
    }
  }

  function lastPathSegment(path) {
    const parts = String(path || "").split(/[\\/]+/).filter(Boolean);
    return parts.length ? parts[parts.length - 1] : "";
  }

  function updateAllUi() {
    updateConfigUi();
    updateConfigControls();
    syncDownloadsSortControls();
    syncRuntimeLimitControls();
    updateArchivePasswordsUi();
    refreshExtractionUi();
    updateAddButton();
    syncQueueView();
    updateLogMeta();
    updateDashboardRecent();
  }

  init().catch((error) => {
    showFatal(t("nav.fatalUnexpected", { error: normalizeError(error) }));
  });
})();

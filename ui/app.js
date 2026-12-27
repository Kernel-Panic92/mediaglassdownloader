"use strict";

(() => {
  const TAURI = window.__TAURI__;
  const invoke = TAURI && TAURI.core && typeof TAURI.core.invoke === "function"
    ? TAURI.core.invoke.bind(TAURI.core)
    : null;
  const listen = TAURI && TAURI.event && typeof TAURI.event.listen === "function"
    ? TAURI.event.listen.bind(TAURI.event)
    : null;

  const MAX_RETRIES = 3;
  const MAX_LOGS = 250;
  const DETECT_DELAY_MS = 150;
  const GITHUB_REPO_URL = "https://github.com/Kernel-Panic92/mediaglassdownloader";
  const GITHUB_RELEASES_URL = GITHUB_REPO_URL + "/releases";
  const GITHUB_ISSUES_URL = GITHUB_REPO_URL + "/issues";
  const GPL_LICENSE_URL = "https://www.gnu.org/licenses/gpl-3.0.html";
  const DOWNLOADS_FILTER_KEY = "mediaglass.downloads.filter";
  const AUTO_UPDATE_CHECK_DELAY_MS = 5000;
  const AUTO_UPDATE_CHECK_INTERVAL_MS = 12 * 60 * 60 * 1000;
  const LAST_UPDATE_CHECK_KEY = "mediaglass.lastUpdateCheck";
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
  const SPEED_HISTORY_LIMIT = 120;
  const SPEED_CHART_WIDTH = 640;
  const SPEED_CHART_BASELINE = 128;
  const SPEED_CHART_TOP = 14;

  const STATUS = {
    queued: { label: "En cola" },
    downloading: { label: "Descargando" },
    paused: { label: "Pausada" },
    completed: { label: "Completada" },
    failed: { label: "Fallida" },
  };
  const CONTROLS = ["running", "paused", "stopped"];
  const LOG_LEVELS = { info: "INFO", warn: "AVISO", error: "ERROR" };
  const TOAST_TONES = ["info", "success", "error"];

  const state = {
    initialized: false,
    pendingEvents: [],
    tasks: [],
    linkPackages: [],
    grabberExpanded: new Set(),
    groups: [],
    groupIndex: new Map(),
    taskIndex: new Map(),
    taskElements: new Map(),
    groupElements: new Map(),
    groupCollapsed: new Map(),
    removingGroups: new Set(),
    selectedTaskIds: new Set(),
    searchQuery: "",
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
    filter: "all",
    omnibarTarget: "grabber",
    activeView: "dashboard",
    recentLogs: [],
    config: {
      downloadDir: "",
      hasPixivToken: false,
      hasXSession: false,
      maxConcurrentDownloads: 2,
      speedLimitKbps: 0,
      organizeByPlatform: true,
      minimizeToTray: true,
      clipboardMonitor: false,
      clipboardAutoEnqueue: true,
      notificationsEnabled: true,
      defaultYoutubeQuality: "best",
      youtubeCookiesBrowser: "",
      startWithWindows: false,
      autoCheckUpdates: true,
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
    dismissedUpdateVersion: "",
    autoUpdateTimer: null,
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
    accountsXCookiesError: false,
    updatingCheck: false,
    updateInfo: null,
    updateError: null,
    liveUpdate: null,
    liveUpdateInstalling: false,
    liveUpdateStage: "",
    liveUpdateDownloaded: 0,
    liveUpdateTotal: null,
    liveUpdatePercent: 0,
    liveUpdateError: "",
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
      "grabber-empty",
      "grabber-start-all-btn",
      "grabber-clear-btn",
      "empty-state",
      "empty-title",
      "empty-text",
      "group-list",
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
      "accounts-x-status",
      "accounts-x-login-btn",
      "accounts-x-login-label",
      "accounts-x-forget-btn",
      "accounts-x-login-status",
      "accounts-x-login-status-text",
      "accounts-x-auth-token",
      "accounts-x-ct0",
      "accounts-x-save-cookies-btn",
      "accounts-x-import-cookies-btn",
      "accounts-x-cookies-file",
      "accounts-x-cookies-status",
      "accounts-ytdlp-status",
      "accounts-youtube-browser",
      "accounts-ytdlp-version",
      "pref-max-concurrent",
      "pref-speed-limit",
      "pref-youtube-quality",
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
      "add-btn",
      "add-label",
      "toast-stack",
      "group-template",
      "task-template",
      "log-template",
      "theme-label",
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
      "about-quit-btn",
      "about-update-panel",
      "about-update-text",
      "about-open-release-btn",
      "about-open-repo-btn",
      "about-open-issues-btn",
      "about-open-releases-btn",
      "about-copy-diagnostics-btn",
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

  async function init() {
    cacheElements();
    bindStaticEvents();
    state.dismissedUpdateVersion = readDismissedUpdateVersion();
    state.filter = readStoredFilter() || "all";
    syncFilterPills();
    updateThemeLabel();
    updateConfigUi();
    showView("dashboard");
    updateAllUi();

    if (!invoke || !listen) {
      showFatal("La API de Tauri no está disponible. Abre MediaGlass como aplicación de escritorio.");
      disableInterface();
      return;
    }

    try {
      await attachBackendListeners();
      const initial = await invoke("get_initial_state");
      applyInitialState(initial);
    } catch (error) {
      showFatal(`No se pudo cargar el estado inicial: ${normalizeError(error)}`);
      disableInterface();
      return;
    }

    state.initialized = true;
    flushPendingEvents();
    updateAllUi();
    refreshYtDlpVersion();
    scheduleStartupUpdateCheck();
  }

  async function attachBackendListeners() {
    await listen("queue-updated", (event) => {
      routeBackendEvent({ type: "queue-updated", payload: event ? event.payload : null });
    });
    await listen("task-progress", (event) => {
      routeBackendEvent({ type: "task-progress", payload: event ? event.payload : null });
    });
    await listen("metrics-updated", (event) => {
      routeBackendEvent({ type: "metrics-updated", payload: event ? event.payload : null });
    });
    await listen("update-progress", (event) => {
      routeBackendEvent({ type: "update-progress", payload: event ? event.payload : null });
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
    await listen("config-updated", (event) => {
      routeBackendEvent({ type: "config-updated", payload: event ? event.payload : null });
    });
    await listen("queue-control-updated", (event) => {
      routeBackendEvent({ type: "queue-control-updated", payload: event ? event.payload : null });
    });
    await listen("log", (event) => {
      routeBackendEvent({ type: "log", payload: event ? event.payload : null });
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

  function handleBackendEvent(event) {
    if (!event) {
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
    if (event.type === "task-progress") {
      applyProgressEvent(event.payload);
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
    state.accountsXCookiesError = false;
    state.taskSpeeds.clear();
    state.selectedTaskIds.clear();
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
  }

  function normalizeConfig(config) {
    const source = config && typeof config === "object" ? config : {};
    const concurrencyRaw = Number(source.maxConcurrentDownloads);
    const concurrency = Number.isFinite(concurrencyRaw)
      ? Math.max(1, Math.min(4, Math.round(concurrencyRaw)))
      : 2;
    const speedRaw = Number(source.speedLimitKbps);
    const speedLimit = Number.isFinite(speedRaw) && speedRaw > 0 ? Math.round(speedRaw) : 0;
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
    return {
      downloadDir: typeof source.downloadDir === "string" ? source.downloadDir : "",
      hasPixivToken: Boolean(source.hasPixivToken),
      hasXSession: Boolean(source.hasXSession),
      maxConcurrentDownloads: concurrency,
      speedLimitKbps: speedLimit,
      organizeByPlatform: source.organizeByPlatform !== false,
      minimizeToTray: source.minimizeToTray !== false,
      clipboardMonitor: Boolean(source.clipboardMonitor),
      clipboardAutoEnqueue: source.clipboardAutoEnqueue !== false,
      notificationsEnabled: source.notificationsEnabled !== false,
      defaultYoutubeQuality,
      youtubeCookiesBrowser: browser,
      startWithWindows: Boolean(source.startWithWindows),
      autoCheckUpdates: source.autoCheckUpdates !== false,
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
      els.prefSpeedLimit,
      els.prefYoutubeQuality,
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
    els.aboutCheckUpdatesBtn.addEventListener("click", handleCheckUpdates);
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
    if (els.aboutOpenGplLink) {
      els.aboutOpenGplLink.addEventListener("click", (event) => {
        event.preventDefault();
        openExternalUrl(GPL_LICENSE_URL);
      });
    }
    els.openDownloadsFolderBtn.addEventListener("click", handleOpenDownloadsFolder);
    els.saveTokenBtn.addEventListener("click", handleSavePixivToken);
    els.forgetTokenBtn.addEventListener("click", handleForgetToken);
    els.accountsPixivBrowserBtn.addEventListener("click", handlePixivBrowserLogin);
    els.accountsPixivLoginBtn.addEventListener("click", handlePixivLogin);
    els.accountsXLoginBtn.addEventListener("click", handleXLogin);
    els.accountsXForgetBtn.addEventListener("click", handleXForget);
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

    const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");
    if (typeof darkQuery.addEventListener === "function") {
      darkQuery.addEventListener("change", updateThemeLabel);
    } else if (typeof darkQuery.addListener === "function") {
      darkQuery.addListener(updateThemeLabel);
    }
  }

  function updateThemeLabel() {
    const dark = window.matchMedia("(prefers-color-scheme: dark)").matches;
    els.themeLabel.textContent = dark ? "Oscuro" : "Claro";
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
      els.accountsXLoginBtn,
      els.accountsXForgetBtn,
      els.accountsXSaveCookiesBtn,
      els.accountsXImportCookiesBtn,
      els.updateYtdlpBtn,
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
    if (els.folderInput) {
      els.folderInput.disabled = true;
    }
  }

  /* ---------------------------------------------------------------------
     Navegación por paneles y modal de nueva descarga
     --------------------------------------------------------------------- */

  const VIEW_META = {
    dashboard: {
      title: "Dashboard",
      subtitle: "Resumen en tiempo real de tu cola y actividad",
    },
    linkgrabber: {
      title: "Capturador de enlaces",
      subtitle: "Paquetes en espera listos para añadir a Descargas",
    },
    downloads: {
      title: "Descargas",
      subtitle: "Lotes agrupados por artista o perfil",
    },
    log: {
      title: "Registro",
      subtitle: "Consola de actividad de la sesión",
    },
    accounts: {
      title: "Cuentas",
      subtitle: "Pixiv, X / Twitter y cookies de YouTube",
    },
    config: {
      title: "Configuración",
      subtitle: "Carpeta, preferencias del motor y seguridad",
    },
    about: {
      title: "Acerca de",
      subtitle: "Versión, actualizaciones, repositorio y diagnóstico",
    },
  };

  function showView(view) {
    if (!hasOwn(VIEW_META, view)) {
      return false;
    }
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
    els.viewTitle.textContent = VIEW_META[view].title;
    els.viewSubtitle.textContent = VIEW_META[view].subtitle;
    els.mainBody.classList.toggle("is-console", view === "log");
    els.mainBody.scrollTop = 0;
    if (view === "log") {
      scrollLogsToBottom();
    }
    return true;
  }

  function isModalOpen() {
    return Boolean(els.newDownloadModal) && !els.newDownloadModal.hidden;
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
      showToast("Pega un enlace para enviarlo al Capturador o a Descargas.", "info");
      els.omnibarInput.focus();
      return;
    }

    const target = state.omnibarTarget === "downloads" ? "downloads" : "grabber";
    els.omnibarInput.value = "";
    showToast("Resolviendo enlace en segundo plano...", "info");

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
          });
          const packages = Number(result && result.packages) || 0;
          const failed = Number(result && result.failed) || 0;
          if (packages <= 0) {
            showToast(
              failed > 0
                ? "No se pudo capturar ningún enlace (" + failed + " omitidos)."
                : "No se pudo capturar ningún enlace.",
              "error"
            );
            return;
          }
          showToast(
            (packages === 1
              ? "1 paquete enviado al Capturador"
              : packages + " paquetes enviados al Capturador") +
              (failed > 0 ? " · " + failed + " omitidos" : "") +
              ".",
            "success"
          );
        } else if (urls.length > 1) {
          const result = await invoke("enqueue_urls", {
            text: urls.join("\n"),
            quality: null,
          });
          const added = Number(result && result.added) || 0;
          const failed = Number(result && result.failed) || 0;
          const urlsAdded = Number(result && result.urlsAdded) || 0;
          if (added <= 0) {
            showToast(
              failed > 0
                ? "No se pudo agregar ningún enlace (" + failed + " omitidos)."
                : "No se pudo agregar ningún enlace.",
              "error"
            );
            return;
          }
          showToast(
            (added === 1 ? "1 descarga agregada" : added + " descargas agregadas") +
              " de " +
              urlsAdded +
              (urlsAdded === 1 ? " enlace" : " enlaces") +
              (failed > 0 ? " · " + failed + " omitidos" : "") +
              ".",
            "success"
          );
        } else {
          const added = await invoke("enqueue_url", {
            url: urls[0],
            quality: null,
          });
          const count = typeof added === "number" ? added : Number(added) || 0;
          showToast(
            count === 1
              ? "1 descarga agregada a la cola."
              : count + " descargas agregadas a la cola.",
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
    if (event.key === "Escape") {
      if (els.deleteModal && !els.deleteModal.hidden) {
        event.preventDefault();
        closeDeleteModal();
        return;
      }
      if (isModalOpen()) {
        event.preventDefault();
        closeNewDownloadModal();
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
      "Sin carpeta";
    const tokenState = state.config.hasPixivToken
      ? "Pixiv listo"
      : "Pixiv requiere iniciar sesión";
    const xState = state.config.hasXSession
      ? "X listo"
      : "X: sesión solo para perfiles";
    els.modalDestination.textContent =
      "Destino: " + folder + " · " + tokenState + " · " + xState;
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
        urls.length > 1 ? urls.length + " enlaces en el lote" : ""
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
        showToast("El archivo no contiene enlaces.", "info");
        return;
      }
      const current = els.urlInput.value.trim();
      els.urlInput.value = current ? current + "\n" + text : text;
      handleUrlInput();
      showToast("Lista importada desde " + (file.name || "archivo.txt") + ".", "success");
    } catch (_error) {
      showToast("No se pudo leer el archivo .txt.", "error");
    } finally {
      if (els.urlsFileInput) {
        els.urlsFileInput.value = "";
      }
    }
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
      els.platformBadge.classList.remove("is-" + ytdlpPlatform.toLowerCase());
    }
    for (const hosterClass of ["is-mediafire", "is-pixeldrain", "is-gofile", "is-gdrive", "is-dropbox"]) {
      els.platformBadge.classList.remove(hosterClass);
    }
    els.platformBadge.classList.add(`is-${mode}`);

    const detectedName = mode === "detected" && platform ? platform : null;
    state.detectedPlatform = detectedName;
    const isYtDlpPlatform = Boolean(detectedName && YTDLP_PLATFORMS.includes(detectedName));
    if (els.youtubeQualityRow) {
      els.youtubeQualityRow.hidden = !isYtDlpPlatform;
    }

    if (detectedName) {
      els.platformBadge.textContent = detectedName;
      if (detectedName === "X") {
        els.platformBadge.classList.add("is-x");
      } else if (detectedName === "Pixiv") {
        els.platformBadge.classList.add("is-pixiv");
      } else if (detectedName === "Directo") {
        els.platformBadge.classList.add("is-direct");
      } else if (isYtDlpPlatform) {
        els.platformBadge.classList.add("is-" + detectedName.toLowerCase());
        if (els.youtubeQuality) {
          els.youtubeQuality.value = state.config.defaultYoutubeQuality || "best";
        }
      } else {
        const hosterClass = HOSTER_CLASS_MAP[detectedName.toLowerCase()];
        if (hosterClass) {
          els.platformBadge.classList.add("is-" + hosterClass);
        }
      }
    } else if (mode === "pending") {
      els.platformBadge.textContent = "Detectando…";
    } else if (mode === "unsupported") {
      els.platformBadge.textContent = "No compatible";
    } else {
      els.platformBadge.textContent = "Sin detectar";
    }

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
      ? "Resolviendo…"
      : urls.length > 1
        ? `Agregar lote (${urls.length})`
        : "Agregar a cola";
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
      showToast("Pega al menos un enlace para agregar la descarga.", "info");
      els.urlInput.focus();
      return;
    }

    const quality =
      YTDLP_PLATFORMS.includes(state.detectedPlatform) && els.youtubeQuality
        ? els.youtubeQuality.value
        : null;

    // El modal se cierra de inmediato: la resolución ocurre en segundo plano.
    resetDownloadModalComposer();
    closeNewDownloadModal();
    setAdding(false);
    showToast("Resolviendo enlace en segundo plano...", "info");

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
          const result = await invoke("enqueue_urls", { text: rawText, quality });
          const added = Number(result && result.added) || 0;
          const failed = Number(result && result.failed) || 0;
          const urlsAdded = Number(result && result.urlsAdded) || 0;
          if (added <= 0) {
            showToast(
              failed > 0
                ? `No se pudo agregar ningún enlace (${failed} omitidos).`
                : "No se pudo agregar ningún enlace.",
              "error"
            );
            return;
          }
          message =
            `${added} ${added === 1 ? "descarga agregada" : "descargas agregadas"} de ` +
            `${urlsAdded} ${urlsAdded === 1 ? "enlace" : "enlaces"}` +
            (failed > 0 ? ` · ${failed} omitidos` : "") +
            ".";
        } else {
          const added = await invoke("enqueue_url", { url: urls[0], quality });
          const count = typeof added === "number" ? added : Number(added) || 0;
          message =
            count === 1
              ? "1 descarga agregada a la cola."
              : `${count} descargas agregadas a la cola.`;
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
      ? Math.max(1, Math.min(4, concurrencyRaw))
      : 2;
    const speedRaw = Number.parseInt(els.prefSpeedLimit.value, 10);
    const speedLimitKbps = Number.isFinite(speedRaw)
      ? Math.max(0, Math.min(1048576, speedRaw))
      : 0;
    const qualityRaw = els.prefYoutubeQuality.value || "best";
    const defaultYoutubeQuality = ["best", "1080", "720", "audio"].includes(qualityRaw)
      ? qualityRaw
      : "best";
    return {
      maxConcurrentDownloads,
      speedLimitKbps,
      organizeByPlatform: Boolean(els.prefOrganize.checked),
      minimizeToTray: Boolean(els.prefMinimizeTray.checked),
      notificationsEnabled: Boolean(els.prefNotifications.checked),
      clipboardMonitor: Boolean(els.prefClipboard.checked),
      clipboardAutoEnqueue: els.prefClipboardMode.value === "auto",
      defaultYoutubeQuality,
      startWithWindows: Boolean(els.prefStartWindows && els.prefStartWindows.checked),
      autoCheckUpdates: Boolean(els.prefAutoUpdates && els.prefAutoUpdates.checked),
    };
  }

  function isPreferencesDirty() {
    if (!els.prefMaxConcurrent) {
      return false;
    }
    const prefs = readPreferenceControls();
    return (
      prefs.maxConcurrentDownloads !== state.config.maxConcurrentDownloads ||
      prefs.speedLimitKbps !== state.config.speedLimitKbps ||
      prefs.organizeByPlatform !== Boolean(state.config.organizeByPlatform) ||
      prefs.minimizeToTray !== Boolean(state.config.minimizeToTray) ||
      prefs.notificationsEnabled !== Boolean(state.config.notificationsEnabled) ||
      prefs.clipboardMonitor !== Boolean(state.config.clipboardMonitor) ||
      prefs.clipboardAutoEnqueue !== Boolean(state.config.clipboardAutoEnqueue) ||
      prefs.defaultYoutubeQuality !== state.config.defaultYoutubeQuality ||
      prefs.startWithWindows !== Boolean(state.config.startWithWindows) ||
      prefs.autoCheckUpdates !== (state.config.autoCheckUpdates !== false)
    );
  }

  async function handleSavePixivToken() {
    if (state.pixivLoginSaving || state.pixivLoggingIn) {
      return;
    }
    const token = els.tokenInput ? els.tokenInput.value.trim() : "";
    if (!token) {
      showToast("Pega un refresh_token de Pixiv válido.", "info");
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
      showToast("Token de Pixiv guardado correctamente.", "success");
    } catch (error) {
      state.pixivLoginError = "No se pudo guardar el token";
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
      showToast("Token de Pixiv olvidado.", "success");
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
      showToast("Sesión de Pixiv iniciada. Token guardado correctamente.", "success");
    } catch (error) {
      const message = normalizeError(error);
      const cancelled = /cancelad/i.test(message);
      state.pixivLoginError = cancelled ? "Inicio de sesión cancelado" : "No se pudo iniciar sesión";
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
      showToast("Selecciona una carpeta de destino primero.", "info");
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
        showToast("Carpeta seleccionada. Guarda la configuración para aplicarla.", "info");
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
      showToast("Selecciona una carpeta de destino.", "error");
      return false;
    }
    const prefs = readPreferenceControls();

    state.savingConfig = true;
    updateConfigControls();

    try {
      const result = await invoke("save_config", {
        downloadDir,
        refreshToken: null,
        clearRefreshToken: null,
        maxConcurrentDownloads: prefs.maxConcurrentDownloads,
        speedLimitKbps: prefs.speedLimitKbps,
        organizeByPlatform: prefs.organizeByPlatform,
        minimizeToTray: prefs.minimizeToTray,
        clipboardMonitor: prefs.clipboardMonitor,
        clipboardAutoEnqueue: prefs.clipboardAutoEnqueue,
        notificationsEnabled: prefs.notificationsEnabled,
        defaultYoutubeQuality: prefs.defaultYoutubeQuality,
        startWithWindows: prefs.startWithWindows,
        autoCheckUpdates: prefs.autoCheckUpdates,
      });

      state.config = normalizeConfig(result);
      state.savedDownloadDir = state.config.downloadDir;
      state.pixivLoginError = null;
      els.folderInput.value = state.config.downloadDir;
      syncPreferencesInputs();
      if (!silent) {
        showToast("Configuración guardada.", "success");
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
    updateLinkGrabberUi();
  }

  function updateLinkGrabberUi() {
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
  }

  async function handleStartGrabberPackage(packageId) {
    try {
      const moved = await invoke("start_linkgrabber_package", { packageId });
      const count = Number(moved) || 0;
      showToast(
        count === 1
          ? "1 descarga movida a Descargas."
          : count + " descargas movidas a Descargas.",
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
        showToast("Carpeta del paquete actualizada.", "success");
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
      showToast("Paquete quitado del Capturador.", "success");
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
      showToast("Archivo quitado del paquete.", "success");
    } catch (error) {
      showToast(normalizeError(error), "error");
    }
  }

  async function handleStartAllGrabber() {
    try {
      const moved = await invoke("start_all_linkgrabber");
      const count = Number(moved) || 0;
      showToast(
        count > 0
          ? count + (count === 1 ? " descarga movida a Descargas." : " descargas movidas a Descargas.")
          : "El Capturador ya está vacío.",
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
      showToast("Capturador limpiado.", "success");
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
      showToast("Pega al menos un enlace para enviarlo al Capturador.", "info");
      els.urlInput.focus();
      return;
    }
    const quality =
      YTDLP_PLATFORMS.includes(state.detectedPlatform) && els.youtubeQuality
        ? els.youtubeQuality.value
        : null;

    // Cerrar el modal de inmediato y resolver el lote en segundo plano.
    resetDownloadModalComposer();
    closeNewDownloadModal();
    setAdding(false);
    showToast("Resolviendo enlace en segundo plano...", "info");

    void (async () => {
      try {
        if (isConfigDirty()) {
          const saved = await persistConfig(true);
          if (!saved) {
            return;
          }
        }
        const result = await invoke("capture_urls", { text: rawText, quality });
        const packages = Number(result && result.packages) || 0;
        const failed = Number(result && result.failed) || 0;
        if (packages <= 0) {
          showToast(
            failed > 0
              ? "No se pudo capturar ningún enlace (" + failed + " omitidos)."
              : "No se pudo capturar ningún enlace.",
            "error"
          );
          return;
        }
        showToast(
          packages +
            (packages === 1
              ? " paquete enviado al Capturador"
              : " paquetes enviados al Capturador") +
            (failed > 0 ? " · " + failed + " omitidos" : "") +
            ".",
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
    const message = typeof payload.message === "string" ? payload.message.trim() : "";
    if (message) {
      showToast(message, payload.success ? "success" : "info");
    }
  }

  function buildGrabberPackageElement(pkg) {
    const tasks = Array.isArray(pkg.tasks) ? pkg.tasks : [];
    const expanded = state.grabberExpanded.has(pkg.id);
    const card = makeElement("article", "grabber-package glass");
    card.dataset.packageId = pkg.id;

    const head = makeElement("div", "grabber-package-head");
    head.appendChild(
      makeElement("span", "provider-badge " + providerClass(pkg.platform), pkg.platform || "yt-dlp")
    );
    const titleRow = makeElement("div", "grabber-package-title-row");
    const titleInput = makeElement("input", "text-input grabber-title-input");
    titleInput.type = "text";
    titleInput.value = typeof pkg.title === "string" ? pkg.title : "";
    titleInput.setAttribute("aria-label", "Nombre del paquete");
    titleInput.addEventListener("change", async () => {
      const value = titleInput.value.trim();
      if (!value) {
        titleInput.value = pkg.title || "";
        showToast("El nombre del paquete no puede estar vacío.", "info");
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
        showToast("Nombre del paquete actualizado.", "success");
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
        tasks.length +
          (tasks.length === 1 ? " archivo" : " archivos") +
          " · Carpeta: " +
          (pkg.destDir || "")
      )
    );

    const controls = makeElement("div", "grabber-package-controls");
    if (pkg.quality !== null && pkg.quality !== undefined && pkg.quality !== "") {
      const qualitySelect = makeElement(
        "select",
        "youtube-quality-select grabber-package-quality"
      );
      qualitySelect.setAttribute("aria-label", "Calidad del paquete");
      for (const [value, label] of [
        ["best", "Mejor MP4"],
        ["1080", "1080p"],
        ["720", "720p"],
        ["audio", "Solo audio"],
      ]) {
        const option = makeElement("option", null, label);
        option.value = value;
        qualitySelect.appendChild(option);
      }
      qualitySelect.value = pkg.quality;
      qualitySelect.addEventListener("change", async () => {
        try {
          const result = await invoke("update_linkgrabber_package", {
            packageId: pkg.id,
            quality: qualitySelect.value,
          });
          if (Array.isArray(result)) {
            applyLinkGrabberPackages(result);
          }
          showToast("Calidad del paquete actualizada.", "success");
        } catch (error) {
          showToast(normalizeError(error), "error");
        }
      });
      controls.appendChild(qualitySelect);
    }

    const startBtn = makeElement("button", "btn btn-primary btn-tiny", "▶ Iniciar este paquete");
    startBtn.type = "button";
    startBtn.addEventListener("click", () => handleStartGrabberPackage(pkg.id));
    controls.appendChild(startBtn);

    const folderBtn = makeElement("button", "btn btn-glass btn-tiny", "Cambiar carpeta");
    folderBtn.type = "button";
    folderBtn.addEventListener("click", () => handleChangeGrabberFolder(pkg));
    controls.appendChild(folderBtn);

    const expandBtn = makeElement(
      "button",
      "btn btn-ghost btn-tiny",
      expanded ? "Ocultar archivos" : "Archivos (" + tasks.length + ")"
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

    const removeBtn = makeElement("button", "btn btn-ghost btn-tiny", "Quitar paquete");
    removeBtn.type = "button";
    removeBtn.addEventListener("click", () => handleRemoveGrabberPackage(pkg.id));
    controls.appendChild(removeBtn);
    card.appendChild(controls);

    const taskList = makeElement("div", "grabber-package-tasks");
    taskList.hidden = !expanded;
    if (expanded) {
      for (const task of tasks) {
        const row = makeElement("div", "grabber-task-row");
        row.appendChild(
          makeElement(
            "span",
            "grabber-task-name",
            task && (task.file_name || task.title) ? task.file_name || task.title : "Archivo"
          )
        );
        const removeTaskBtn = makeElement("button", "btn btn-ghost btn-tiny", "Quitar archivo");
        removeTaskBtn.type = "button";
        removeTaskBtn.addEventListener("click", () =>
          handleRemoveGrabberTask(pkg.id, task.id)
        );
        row.appendChild(removeTaskBtn);
        taskList.appendChild(row);
      }
    }
    card.appendChild(taskList);
    return card;
  }

  function renderLinkGrabberList() {
    if (!els.grabberList) {
      return;
    }
    els.grabberList.replaceChildren();
    const hasPackages = state.linkPackages.length > 0;
    setHidden(els.grabberEmpty, hasPackages);
    setHidden(els.grabberList, !hasPackages);
    if (!hasPackages) {
      return;
    }
    for (const pkg of state.linkPackages) {
      els.grabberList.appendChild(buildGrabberPackageElement(pkg));
    }
  }

  function updateConfigUi() {
    if (!els.folderInput) {
      return;
    }
    if (els.tokenInput) {
      els.tokenInput.placeholder = state.config.hasPixivToken
        ? "Token guardado · escribe uno nuevo para reemplazarlo"
        : "Pega tu refresh_token de Pixiv";
    }
    setHidden(els.forgetTokenBtn, !state.config.hasPixivToken);

    const dirty = isConfigDirty();
    els.configDirty.classList.toggle("is-dirty", dirty);
    els.configDirty.classList.toggle("is-ready", !dirty);
    setText(els.configDirty, dirty ? "Cambios sin guardar" : "Configuración al día");

    updatePixivLoginUi();
    updateXLoginUi();
    updateAccountsUi();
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
    let label = "Sin sesión de Pixiv";
    if (state.pixivLoggingIn) {
      stateKey = "pending";
      label = "Esperando inicio de sesión...";
    } else if (state.pixivLoginError) {
      stateKey = "error";
      label = state.pixivLoginError;
    } else if (state.config.hasPixivToken) {
      stateKey = "ready";
      label = "Pixiv listo";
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
    let label = "Sin sesión de X";
    if (state.xLoggingIn) {
      stateKey = "pending";
      label = "Esperando inicio de sesión...";
    } else if (state.xLoginError) {
      stateKey = "error";
      label = state.xLoginError;
    } else if (state.config.hasXSession) {
      stateKey = "ready";
      label = "Sesión de X lista";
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
      showToast(
        "Sesión de X iniciada. Ya puedes descargar perfiles completos.",
        "success"
      );
    } catch (error) {
      const message = normalizeError(error);
      const cancelled = /cancelad/i.test(message);
      state.xLoginError = cancelled
        ? "Inicio de sesión cancelado"
        : "No se pudo iniciar sesión";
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
      showToast("Sesión de X olvidada.", "success");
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
    setText(els.accountsPixivStatus, pixivConnected ? "Conectada" : "Sin conectar");
    setClass(els.accountsPixivStatus, "is-online", pixivConnected);
    setClass(els.accountsPixivStatus, "is-offline", !pixivConnected);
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
        state.pixivLoggingIn ? "Iniciando sesión..." : "Iniciar sesión integrada"
      );
    }
    for (const control of [els.tokenInput, els.saveTokenBtn, els.forgetTokenBtn]) {
      if (control) {
        control.disabled = accountBusy;
      }
    }
    if (els.saveTokenBtn) {
      setText(els.saveTokenBtn, state.pixivLoginSaving ? "Guardando..." : "Guardar token");
    }
    if (els.forgetTokenBtn) {
      setHidden(els.forgetTokenBtn, !pixivConnected);
    }

    const xConnected = Boolean(state.config.hasXSession);
    setText(els.accountsXStatus, xConnected ? "Conectada" : "Sin conectar");
    setClass(els.accountsXStatus, "is-online", xConnected);
    setClass(els.accountsXStatus, "is-offline", !xConnected);
    if (els.accountsXLoginBtn) {
      els.accountsXLoginBtn.disabled = accountBusy;
      els.accountsXLoginBtn.classList.toggle("is-busy", state.xLoggingIn);
      setText(
        els.accountsXLoginLabel,
        state.xLoggingIn
          ? "Esperando inicio de sesión..."
          : xConnected
            ? "Renovar sesión de X"
            : "Iniciar sesión con X"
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
      let cookieStatus = state.accountsXCookiesMessage || "";
      if (state.xImportingCookies) {
        cookieStatus = "Importando cookies.txt...";
      } else if (state.accountsXCookiesError && cookieStatus) {
        els.accountsXCookiesStatus.classList.add("is-error");
      } else if (cookieStatus) {
        els.accountsXCookiesStatus.classList.add("is-ready");
      }
      setText(els.accountsXCookiesStatus, cookieStatus);
    }

    if (els.accountsYoutubeBrowser) {
      els.accountsYoutubeBrowser.value = state.config.youtubeCookiesBrowser || "";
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
      state.accountsXCookiesMessage = "Pega auth_token y ct0.";
      state.accountsXCookiesError = true;
      updateAccountsUi();
      updateConfigControls();
      return;
    }
    state.xManualSaving = true;
    state.accountsXCookiesMessage = "Guardando cookies...";
    state.accountsXCookiesError = false;
    updateAccountsUi();
    updateConfigControls();
    try {
      const result = await invoke("save_x_session_manual", { authToken, ct0 });
      state.config = normalizeConfig(result);
      state.xLoginError = null;
      state.accountsXCookiesMessage = "Sesión de X guardada con cookies.";
      state.accountsXCookiesError = false;
      if (els.accountsXAuthToken) {
        els.accountsXAuthToken.value = "";
      }
      if (els.accountsXCt0) {
        els.accountsXCt0.value = "";
      }
      showToast("Sesión de X guardada con cookies.", "success");
    } catch (error) {
      state.accountsXCookiesMessage = "No se pudieron guardar las cookies.";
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
    state.accountsXCookiesMessage = "Importando cookies.txt...";
    state.accountsXCookiesError = false;
    updateAccountsUi();
    updateConfigControls();
    try {
      const content = await file.text();
      const result = await invoke("import_x_cookies_txt", { content });
      state.config = normalizeConfig(result);
      state.xLoginError = null;
      state.accountsXCookiesMessage = "Cookies importadas desde " + (file.name || "cookies.txt") + ".";
      state.accountsXCookiesError = false;
      showToast("Cookies de X importadas correctamente.", "success");
    } catch (error) {
      state.accountsXCookiesMessage = normalizeError(error);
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
      ? "Comprobando..."
      : state.ytDlpVersion
        ? "Versión instalada: " + state.ytDlpVersion
        : "No instalado";
    setText(els.configYtdlpVersion, versionText);
    setText(els.accountsYtdlpVersion, versionText);
    if (els.accountsYtdlpStatus) {
      setText(
        els.accountsYtdlpStatus,
        !state.ytDlpVersionLoaded
          ? "Comprobando..."
          : state.ytDlpVersion
            ? "Conectada"
            : "Sin conectar"
      );
      setClass(els.accountsYtdlpStatus, "is-online", Boolean(state.ytDlpVersion));
      setClass(els.accountsYtdlpStatus, "is-offline", !state.ytDlpVersion);
    }
    if (els.updateYtdlpBtn) {
      els.updateYtdlpBtn.disabled = state.updatingYtDlp;
      setText(
        els.updateYtdlpBtn,
        state.updatingYtDlp ? "Actualizando..." : "Actualizar yt-dlp"
      );
    }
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
          ? "yt-dlp actualizado a la versión " + state.ytDlpVersion + "."
          : "yt-dlp actualizado correctamente.",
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
    els.prefSpeedLimit.value = String(state.config.speedLimitKbps || 0);
    els.prefYoutubeQuality.value = state.config.defaultYoutubeQuality || "best";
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
    if (els.youtubeQuality) {
      els.youtubeQuality.value = state.config.defaultYoutubeQuality || "best";
    }
  }

  async function handleYoutubeBrowserChange() {
    const browser = els.accountsYoutubeBrowser.value || null;
    try {
      const result = await invoke("set_youtube_cookies_browser", { browser });
      state.config = normalizeConfig(result);
      updateConfigUi();
      showToast("Configuración de YouTube guardada", "success");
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
      showToast(
        "Pixiv se abrió en tu navegador predeterminado. Inicia sesión allí y vuelve a MediaGlass.",
        "info"
      );
    } catch (error) {
      state.pixivLoginError = "No se pudo abrir el navegador";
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
    state.config = normalizeConfig(payload);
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

  function handleClipboardUrlDetected(payload) {
    const url = payload && typeof payload.url === "string" ? payload.url.trim() : "";
    if (!url) {
      return;
    }
    const platform =
      payload && typeof payload.platform === "string" && payload.platform.trim()
        ? payload.platform.trim()
        : "Enlace";
    const modalOpen = isModalOpen();
    const hasInput = Boolean(els.urlInput && els.urlInput.value.trim());
    if (!modalOpen || !hasInput) {
      openNewDownloadModal();
      els.urlInput.value = url;
      handleUrlInput();
      showToast(
        "Enlace detectado en el portapapeles (" + platform + "). Pulsa Agregar a cola para confirmar.",
        "success"
      );
    } else if (els.urlInput.value.trim() !== url) {
      showToast(
        "Enlace copiado detectado (" + platform + "). Vacía el campo actual para usarlo.",
        "info"
      );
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
        ? "Motor activo"
        : engineKey === "paused"
          ? "Motor pausado"
          : "Motor detenido"
    );
    if (els.aboutCheckUpdatesBtn) {
      els.aboutCheckUpdatesBtn.disabled = state.updatingCheck;
      setText(
        els.aboutCheckUpdatesBtn,
        state.updatingCheck ? "Buscando actualizaciones..." : "Buscar actualizaciones"
      );
    }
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
      text = "Consultando GitHub...";
    } else if (state.updateError) {
      showPanel = true;
      text = state.updateError;
    } else if (state.updateInfo) {
      showPanel = true;
      if (state.updateInfo.updateAvailable) {
        text =
          "Nueva versión disponible: v" +
          state.updateInfo.latestVersion +
          " (actual v" +
          state.updateInfo.currentVersion +
          ").";
        if (liveInfo && liveInfo.portable) {
          text +=
            " Estás en modo portable: descarga el instalador desde GitHub Releases.";
        }
        if (canLiveInstall) {
          showInstall = true;
        } else {
          showRelease = true;
        }
      } else {
        text = "Ya tienes la última versión (v" + state.updateInfo.currentVersion + ").";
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
          "MediaGlass v" + normalizeUpdateVersionLabel(info.latestVersion) + " disponible"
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
    updateLiveUpdateProgressUi();
  }

  function updateLiveUpdateProgressUi() {
    const labels = {
      downloading: "Descargando actualización...",
      verifying: "Verificando firma e instalando...",
      restarting: "Reiniciando MediaGlass...",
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
  }

  function handleUpdateProgress(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const stage = typeof payload.stage === "string" ? payload.stage : "downloading";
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
    if (stage === "verifying" || stage === "restarting") {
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

  async function handleInstallLiveUpdate() {
    if (state.liveUpdateInstalling) {
      return;
    }
    const live = state.liveUpdate;
    if (!state.updateInfo || !state.updateInfo.updateAvailable || !live || !live.canInstall) {
      showToast(
        "La actualización en vivo no está disponible; descarga la nueva versión desde GitHub Releases.",
        "info"
      );
      return;
    }
    state.liveUpdateInstalling = true;
    state.liveUpdateError = "";
    state.liveUpdateStage = "downloading";
    state.liveUpdateDownloaded = 0;
    state.liveUpdateTotal = null;
    state.liveUpdatePercent = 0;
    updateAboutUi();
    try {
      await invoke("install_live_update");
      state.liveUpdateStage = "restarting";
      state.liveUpdatePercent = 100;
      updateLiveUpdateProgressUi();
    } catch (error) {
      state.liveUpdateInstalling = false;
      state.liveUpdateStage = "";
      state.liveUpdatePercent = 0;
      state.liveUpdateError = normalizeError(error);
      updateAboutUi();
      showToast(state.liveUpdateError, "error");
    }
  }

  function updateReleaseUrl() {
    const url =
      state.updateInfo &&
      typeof state.updateInfo.releaseUrl === "string" &&
      state.updateInfo.releaseUrl.trim()
        ? state.updateInfo.releaseUrl.trim()
        : GITHUB_RELEASES_URL;
    return url;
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
    showToast("No se volverá a avisar de MediaGlass v" + version + ".", "info");
  }

  function readLastUpdateCheck() {
    const value = Number(readStorageValue(LAST_UPDATE_CHECK_KEY));
    return Number.isFinite(value) && value > 0 ? value : 0;
  }

  function markUpdateCheckNow() {
    writeStorageValue(LAST_UPDATE_CHECK_KEY, String(Date.now()));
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
      throw new Error("Respuesta de actualizaciones inválida.");
    }
    if (info.updateAvailable) {
      state.liveUpdate = await fetchLiveUpdateInfo();
    } else {
      state.liveUpdate = null;
    }
    return info;
  }

  async function performAutoUpdateCheck() {
    try {
      const info = await fetchUpdateInfo();
      state.updateInfo = info;
      applyUpdateNotification(info);
      if (state.activeView === "about") {
        updateAboutUi();
      }
    } catch (_error) {
      // Los fallos de red o de la API se ignoran silenciosamente en segundo plano.
    }
  }

  function scheduleStartupUpdateCheck() {
    if (!state.config.autoCheckUpdates) {
      return;
    }
    const now = Date.now();
    const lastCheck = readLastUpdateCheck();
    if (lastCheck > 0 && now - lastCheck < AUTO_UPDATE_CHECK_INTERVAL_MS) {
      return;
    }
    state.autoUpdateTimer = window.setTimeout(() => {
      state.autoUpdateTimer = null;
      if (!state.config.autoCheckUpdates) {
        return;
      }
      markUpdateCheckNow();
      void performAutoUpdateCheck();
    }, AUTO_UPDATE_CHECK_DELAY_MS);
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
      if (info.updateAvailable && !isUpdateDismissed(info)) {
        showToast(
          "Nueva versión disponible: v" + info.latestVersion + ".",
          "info"
        );
      } else if (!info.updateAvailable) {
        showToast(
          "Ya tienes la última versión (v" + info.currentVersion + ").",
          "success"
        );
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
    setText(els.aboutDiagnosticsStatus, "Copiando...");
    try {
      await invoke("copy_diagnostic_info");
      els.aboutDiagnosticsStatus.classList.add("is-ready");
      setText(els.aboutDiagnosticsStatus, "Diagnóstico copiado al portapapeles.");
      showToast("Información de diagnóstico copiada al portapapeles.", "success");
    } catch (error) {
      els.aboutDiagnosticsStatus.classList.add("is-error");
      setText(els.aboutDiagnosticsStatus, "No se pudo copiar el diagnóstico.");
      showToast(normalizeError(error), "error");
    }
  }

  function handleToggleLicense() {
    if (!els.aboutLicenseText) {
      return;
    }
    const willShow = els.aboutLicenseText.hidden;
    setHidden(els.aboutLicenseText, !willShow);
    setText(els.aboutShowLicenseBtn, willShow ? "Ocultar licencia" : "Ver licencia");
  }

  function handleClipboardAutoEnqueueResult(payload) {
    if (!payload || typeof payload !== "object") {
      return;
    }
    const message = typeof payload.message === "string" ? payload.message.trim() : "";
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
      els.prefSpeedLimit,
      els.prefYoutubeQuality,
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
    els.browseLabel.textContent = state.pickingFolder ? "Abriendo…" : "Examinar";
    setText(
      els.saveConfigLabel,
      state.savingConfig ? "Guardando…" : "Guardar configuración"
    );

    if (els.tokenInput) {
      els.tokenInput.disabled = accountBusy;
    }
    if (els.saveTokenBtn) {
      els.saveTokenBtn.disabled = accountBusy;
      setText(els.saveTokenBtn, state.pixivLoginSaving ? "Guardando..." : "Guardar token");
    }
    if (els.forgetTokenBtn) {
      els.forgetTokenBtn.disabled = accountBusy;
    }
    if (els.updateYtdlpBtn) {
      els.updateYtdlpBtn.disabled = state.updatingYtDlp;
    }
    updateYtDlpUi();
    updateAccountsUi();
  }

  /* ---------------------------------------------------------------------
     Cola: agrupación por lotes, filtros, dashboard y DOM en sitio
     --------------------------------------------------------------------- */

  const FILTERS = {
    all: {
      emptyTitle: "Tu cola está vacía",
      emptyText:
        "Pega un enlace de Pixiv o X arriba para empezar. Las descargas se pueden pausar y reanudar sin perder lo avanzado.",
    },
    active: {
      emptyTitle: "No hay descargas en curso",
      emptyText:
        "Cuando agregues enlaces o reanudes la cola, verás aquí las descargas pendientes y activas.",
    },
    completed: {
      emptyTitle: "Aún no hay descargas completadas",
      emptyText:
        "Los archivos terminados aparecerán aquí y podrás abrir la carpeta de su lote.",
    },
    failed: {
      emptyTitle: "No hay descargas fallidas",
      emptyText:
        "Si alguna descarga falla tras los reintentos, aparecerá aquí para que puedas reintentarla.",
    },
  };

  function statusInfo(status) {
    if (typeof status === "string") {
      const key = hasOwn(STATUS, status) ? status : "queued";
      return { key, label: STATUS[key].label, reason: "" };
    }
    if (status && typeof status === "object") {
      const raw = typeof status.state === "string" ? status.state : "queued";
      const key = hasOwn(STATUS, raw) ? raw : "queued";
      const reason = typeof status.reason === "string" ? status.reason : "";
      return { key, label: STATUS[key].label, reason };
    }
    return { key: "queued", label: STATUS.queued.label, reason: "" };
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
    return provider || "Descargas";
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
    if (normalized === "youtube") {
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
              : "Descarga",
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
      return stats.failed + (stats.failed === 1 ? " fallida" : " fallidas");
    }
    if (stats.downloading > 0) {
      return "Descargando…";
    }
    if (stats.paused > 0) {
      return "En pausa";
    }
    if (stats.total > 0 && stats.completed === stats.total) {
      return "Lote completado";
    }
    return "En cola";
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
      return safe.toLocaleString("es-ES", {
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
      counter: hit(".group-counter"),
      progress: hit(".group-progress"),
      fill: hit(".group-progress-fill"),
      taskList: hit(".group-task-list"),
      openBtn: hit('[data-group-action="open"]'),
      removeBtn: hit('[data-group-action="remove"]'),
      removeLabel: hit(".group-remove-label"),
      toggleBtn: hit('[data-group-action="toggle"]'),
      toggleLabel: hit(".group-toggle-label"),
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

  async function handleOpenTaskFile(taskId) {
    const task = state.taskIndex.get(taskId);
    if (!task || statusInfo(task.status).key !== "completed") {
      return;
    }
    const path = taskOpenablePath(task);
    if (!path) {
      showToast("No se encontró la ruta del archivo completado.", "error");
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
      openBtn: hit(".task-open-btn"),
      removeBtn: hit(".task-remove-btn"),
    };
    if (refs.checkbox) {
      refs.checkbox.addEventListener("change", () => {
        setTaskSelection(task.id, refs.checkbox.checked);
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
          : "Descarga";
    if (refs.title.textContent !== titleText) {
      refs.title.textContent = titleText;
      refs.title.title = titleText;
    }

    const provider =
      typeof task.provider === "string" && task.provider.trim()
        ? task.provider.trim()
        : "Descarga";
    const metaParts = [provider];
    if (Number(task.page_count) > 1) {
      metaParts.push("Página " + (Number(task.page) || 1) + " de " + Number(task.page_count));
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
      setAttr(refs.progress, "aria-valuetext", "Calculando tamaño de descarga");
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
      bytesText = formatBytes(downloaded) + " de " + formatBytes(total);
    } else if (info.key === "queued") {
      bytesText = "En espera";
    } else if (downloaded > 0) {
      bytesText = formatBytes(downloaded) + " descargados";
    } else if (info.key === "downloading") {
      bytesText = "Iniciando…";
    } else {
      bytesText = "Sin datos";
    }
    setText(refs.bytes, bytesText);

    const attempts = Number(task.attempts) || 0;
    const showAttempts = info.key === "downloading" && attempts > 0;
    setHidden(refs.attempts, !showAttempts);
    setText(
      refs.attempts,
      showAttempts
        ? "Reintento " + Math.min(attempts, MAX_RETRIES) + "/" + MAX_RETRIES
        : ""
    );
    if (showAttempts && typeof task.error === "string" && task.error) {
      setAttr(refs.attempts, "title", task.error);
    } else {
      removeAttr(refs.attempts, "title");
    }

    const errorText =
      info.key === "failed"
        ? info.reason || (typeof task.error === "string" && task.error) || "Error desconocido"
        : "";
    setHidden(refs.error, !errorText);
    setText(refs.error, errorText);
    if (errorText) {
      setAttr(refs.error, "title", errorText);
    } else {
      removeAttr(refs.error, "title");
    }

    const completed = info.key === "completed";
    setHidden(refs.openBtn, !completed);
    if (completed) {
      setAttr(refs.openBtn, "title", "Abrir archivo: " + task.file_name);
      setAttr(refs.openBtn, "aria-label", "Abrir archivo " + task.file_name);
    } else {
      removeAttr(refs.openBtn, "title");
      removeAttr(refs.openBtn, "aria-label");
    }

    const selected = state.selectedTaskIds.has(task.id);
    if (refs.checkbox) {
      refs.checkbox.checked = selected;
    }
    setClass(refs.root, "is-selected", selected);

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
    ].join("|");
    if (state.groupSignatures.get(groupId) === signature) {
      return;
    }

    const badgeClass = "provider-badge " + providerClass(group.provider);
    if (refs.badge.className !== badgeClass) {
      refs.badge.className = badgeClass;
    }
    setText(refs.badge, group.provider);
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
      stats.completed + " de " + stats.total + " completadas (" + stats.percent + "%)"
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
      group.dir ? "Abrir carpeta: " + group.dir : "La carpeta del lote aún no está disponible"
    );

    if (refs.removeBtn.disabled !== removing) {
      refs.removeBtn.disabled = removing;
    }
    setText(refs.removeLabel, removing ? "Quitando…" : "Quitar lote");

    state.groupSignatures.set(groupId, signature);
  }

  function syncQueueView() {
    state.queueSyncPending = false;
    state.pendingProgressTasks.clear();
    state.pendingProgressGroups.clear();

    rebuildGroups();

    const desiredGroupIds = state.groups.map((group) => group.id);
    const activeTaskIds = new Set(state.taskIndex.keys());

    // 1) Solo elimina nodos de tareas que ya no existen.
    for (const [taskId, refs] of Array.from(state.taskElements.entries())) {
      if (!activeTaskIds.has(taskId)) {
        refs.root.remove();
        state.taskElements.delete(taskId);
        state.taskSignatures.delete(taskId);
        state.taskStatusKeys.delete(taskId);
      }
    }

    // 2) Crea únicamente grupos/tareas nuevos; los existentes se actualizan en sitio.
    for (const group of state.groups) {
      if (!state.groupCollapsed.has(group.id)) {
        state.groupCollapsed.set(group.id, group.tasks.length > 3);
      }
      const groupRefs = ensureGroupElement(group);
      if (!groupRefs) {
        continue;
      }

      const nextTaskIds = group.tasks.map((task) => task.id);
      const previousTaskIds = state.groupTaskOrder.get(group.id);
      const taskMembershipChanged =
        !previousTaskIds ||
        previousTaskIds.length !== nextTaskIds.length ||
        previousTaskIds.some((id, index) => id !== nextTaskIds[index]);

      // Crear solo nodos de tareas nuevas (o reubicar si cambiara de grupo).
      for (const task of group.tasks) {
        let refs = state.taskElements.get(task.id);
        if (!refs) {
          refs = ensureTaskElement(task, groupRefs);
          if (refs) {
            syncTaskStatic(refs, task);
          }
        } else if (refs.root.parentElement !== groupRefs.taskList) {
          groupRefs.taskList.appendChild(refs.root);
        }
      }

      // Solo tocar el orden del DOM si cambió la membresía/orden de IDs del grupo.
      if (taskMembershipChanged) {
        const desiredTaskNodes = group.tasks
          .map((task) => state.taskElements.get(task.id))
          .filter(Boolean)
          .map((refs) => refs.root);
        syncChildOrder(groupRefs.taskList, desiredTaskNodes);
        state.groupTaskOrder.set(group.id, nextTaskIds);
      }

      // Solo aplicar cambios visuales a tareas cuya firma cambió.
      for (const task of group.tasks) {
        if (state.taskSignatures.get(task.id) !== taskVisualSignature(task)) {
          applyTaskToElement(task);
        }
      }
      updateGroupCard(group.id);
    }

    // 3) Elimina tarjetas de grupo obsoletas.
    for (const [gid, refs] of Array.from(state.groupElements.entries())) {
      if (!state.groupIndex.has(gid)) {
        refs.root.remove();
        state.groupElements.delete(gid);
        state.groupTaskOrder.delete(gid);
        state.groupSignatures.delete(gid);
      }
    }

    // 4) Solo reordena grupos si cambió la secuencia de IDs de grupo.
    const previousGroupIds = state.renderedGroupOrder || [];
    const groupOrderChanged =
      previousGroupIds.length !== desiredGroupIds.length ||
      previousGroupIds.some((id, index) => id !== desiredGroupIds[index]);
    if (groupOrderChanged) {
      const desiredGroupRoots = state.groups
        .map((group) => state.groupElements.get(group.id))
        .filter(Boolean)
        .map((refs) => refs.root);
      syncChildOrder(els.groupList, desiredGroupRoots);
      state.renderedGroupOrder = desiredGroupIds;
    }

    applyVisibility();
    updateQueueSummary();
    updateFilterCounts();
    updateDashboard();
    updateControls();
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
    return normalizeSearchText(state.searchQuery).split(/\s+/).filter(Boolean);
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
    return matchesFilter(task, state.filter) && taskMatchesSearch(task, group, terms);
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
      setText(els.batchCount, count + (count === 1 ? " seleccionado" : " seleccionados"));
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

  function applyVisibility() {
    let visibleGroups = 0;
    const terms = currentSearchTerms();
    const visibleTaskIds = new Set();

    for (const group of state.groups) {
      const refs = state.groupElements.get(group.id);
      if (!refs) {
        continue;
      }
      const matching = group.tasks.filter((task) => matchesCurrentView(task, group, terms));
      const visible = matching.length > 0;
      setHidden(refs.root, !visible);
      if (!visible) {
        continue;
      }
      visibleGroups += 1;

      const matchingIds = new Set(matching.map((task) => task.id));
      for (const task of group.tasks) {
        const taskRefs = state.taskElements.get(task.id);
        if (taskRefs) {
          setHidden(taskRefs.root, !matchingIds.has(task.id));
        }
        if (matchingIds.has(task.id)) {
          visibleTaskIds.add(task.id);
        }
      }

      // Durante una búsqueda los lotes con coincidencias se muestran expandidos.
      const searching = state.searchQuery.trim().length > 0;
      const collapsed = searching ? false : Boolean(state.groupCollapsed.get(group.id));
      setHidden(refs.taskList, collapsed);
      setAttr(refs.toggleBtn, "aria-expanded", collapsed ? "false" : "true");
      setText(refs.toggleLabel, collapsed ? "Expandir" : "Contraer");
      setAttr(
        refs.toggleBtn,
        "title",
        collapsed
          ? "Mostrar " +
              matching.length +
              (matching.length === 1 ? " archivo" : " archivos") +
              " del lote"
          : "Ocultar los archivos del lote"
      );
    }

    // La selección solo conserva tareas visibles con el filtro/búsqueda actual.
    for (const id of Array.from(state.selectedTaskIds)) {
      if (!visibleTaskIds.has(id)) {
        state.selectedTaskIds.delete(id);
      }
    }

    const showEmpty = visibleGroups === 0;
    setHidden(els.emptyState, !showEmpty);
    setHidden(els.groupList, showEmpty);
    if (showEmpty) {
      const hasTasks = state.tasks.length > 0;
      const query = state.searchQuery.trim();
      if (hasTasks && query) {
        setText(els.emptyTitle, "Sin resultados para la búsqueda");
        setText(
          els.emptyText,
          'Ninguna descarga coincide con "' +
            query +
            '" y el filtro actual. Prueba con otro término o limpia la búsqueda.'
        );
      } else {
        const meta = hasTasks ? FILTERS[state.filter] || FILTERS.all : FILTERS.all;
        setText(els.emptyTitle, meta.emptyTitle);
        setText(els.emptyText, meta.emptyText);
      }
    }

    updateSelectionUi(visibleTaskIds);
  }

  function setFilter(filter) {
    if (!hasOwn(FILTERS, filter)) {
      return;
    }
    state.filter = filter;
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
    state.searchQuery = els.queueSearchInput ? els.queueSearchInput.value : "";
    if (els.queueSearchClear) {
      els.queueSearchClear.hidden = state.searchQuery.length === 0;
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
      showToast("La carpeta del lote aún no está disponible.", "info");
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
      const noun = count === 1 ? "tarea" : "tareas";
      summary =
        "Se quitará el lote «" +
        (group ? group.title : "") +
        "» de la lista (" +
        count +
        " " +
        noun +
        ").";
    } else {
      const count = pending.ids.length;
      summary =
        count === 1
          ? "Se eliminará 1 tarea de la lista."
          : "Se eliminarán " + count + " tareas de la lista.";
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
    const diskSuffix = deleteFromDisk ? " Archivos borrados del disco." : "";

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
            ? "Se quitó 1 tarea del lote."
            : "Lote eliminado de la cola (" + count + " tareas).") + diskSuffix,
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
          ? "1 tarea eliminada de la cola."
          : removed + " tareas eliminadas de la cola.") + diskSuffix,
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
      showToast("No hay tareas activas o en cola entre las seleccionadas.", "info");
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
        ids.length === 1 ? "1 tarea pausada." : ids.length + " tareas pausadas.",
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
      showToast("No hay tareas pausadas o fallidas entre las seleccionadas.", "info");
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
          ? "1 tarea reanudada o reintentada."
          : ids.length + " tareas reanudadas o reintentadas.",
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
      showToast("No hay tareas activas o en cola entre las seleccionadas.", "info");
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
        ids.length === 1 ? "1 tarea cancelada." : ids.length + " tareas canceladas.",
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
    if (!els.kpiProgressValue) {
      return;
    }
    const total = state.tasks.length;
    const counts = countTasks();
    const completed = counts.completed;
    const percent = total > 0 ? Math.round((completed / total) * 100) : 0;
    const percentText = percent + "%";
    const countText = completed + " / " + total + " completadas";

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

    let kpiEtaText = "Sin descargas activas";
    let speedDetail = total > 0 ? "En espera de descargas" : "Sin actividad";
    if (runningWithPending) {
      if (etaSeconds !== null && Number.isFinite(etaSeconds)) {
        kpiEtaText = formatEta(etaSeconds);
        speedDetail = "Ritmo global de la cola";
      } else {
        kpiEtaText = "Descargando lote...";
        speedDetail = "Descargando lote...";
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
      completedCount +
        (completedCount === 1 ? " completada · " : " completadas · ") +
        progressCount +
        " en progreso"
    );

    // Resumen por plataforma y fallidas.
    const platforms = new Map();
    for (const task of state.tasks) {
      const provider =
        typeof task.provider === "string" && task.provider.trim()
          ? task.provider.trim()
          : "Otros";
      platforms.set(provider, (platforms.get(provider) || 0) + 1);
    }
    if (platforms.size === 0) {
      setText(els.kpiPlatformsValue, "Sin tareas");
    } else {
      const parts = Array.from(platforms.entries())
        .sort((left, right) => right[1] - left[1] || left[0].localeCompare(right[0], "es"))
        .map(([name, count]) => name + ": " + count);
      setText(els.kpiPlatformsValue, parts.join(" · "));
    }

    const failed = counts.failed;
    setText(
      els.kpiFailedValue,
      failed > 0
        ? failed + (failed === 1 ? " fallida por reintentar" : " fallidas por reintentar")
        : "Sin fallidas"
    );
    setClass(els.kpiFailedValue, "is-warning", failed > 0);
    setClass(
      els.kpiFailedValue,
      "is-success",
      failed === 0 && total > 0 && completed === total
    );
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
    if (state.visualFrame !== null) {
      return;
    }
    state.visualFrame = window.requestAnimationFrame(flushVisualUpdates);
  }

  function flushVisualUpdates() {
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
      if (state.taskSignatures.get(taskId) !== taskVisualSignature(task)) {
        applyTaskToElement(task);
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
    }
  }

  function updateQueueSummary() {
    const total = state.tasks.length;
    if (els.navDownloadsCount) {
      els.navDownloadsCount.textContent = String(total);
      els.navDownloadsCount.hidden = total === 0;
    }
    if (total === 0) {
      els.queueSummary.textContent = "Sin tareas";
      return;
    }

    const counts = countTasks();
    const active = counts.queued + counts.downloading + counts.paused;
    const parts = [total + (total === 1 ? " tarea" : " tareas")];
    if (active > 0) {
      parts.push(active + (active === 1 ? " pendiente" : " pendientes"));
    }
    if (counts.completed > 0) {
      parts.push(counts.completed + (counts.completed === 1 ? " completada" : " completadas"));
    }
    if (counts.failed > 0) {
      parts.push(counts.failed + (counts.failed === 1 ? " fallida" : " fallidas"));
    }
    els.queueSummary.textContent = parts.join(" · ");
  }

  function updateControls() {
    const counts = countTasks();
    const paused = state.control === "paused" || state.control === "stopped";

    els.pauseBtn.disabled = state.queueBusy || state.control === "stopped";
    els.pauseBtn.classList.toggle("is-resume", paused);
    els.pauseBtn.title = paused ? "Reanudar la cola" : "Pausar la cola";
    els.pauseLabel.textContent = paused ? "Reanudar" : "Pausar";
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
        ? "Motor activo"
        : engineKey === "paused"
          ? "Pausado"
          : "Detenido";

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
        resuming
          ? "Cola reanudada."
          : "Cola pausada. Puedes reanudarla cuando quieras.",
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
      showToast("Descargas detenidas. Puedes reanudarlas cuando quieras.", "success");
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
      showToast("Las tareas fallidas volvieron a la cola.", "success");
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
      showToast("Tareas completadas eliminadas de la cola.", "success");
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

  function appendLog(payload) {
    if (!payload || typeof payload.message !== "string") {
      return;
    }
    const level = normalizeLogLevel(payload.level);
    state.recentLogs.push({
      level,
      message: payload.message,
      timestamp: payload.timestamp,
    });
    if (state.recentLogs.length > 24) {
      state.recentLogs.splice(0, state.recentLogs.length - 24);
    }

    const fragment = els.logTemplate.content.cloneNode(true);
    const entry = fragment.querySelector(".log-entry");
    if (entry) {
      entry.className = "log-entry log-" + level;
      entry.querySelector(".log-time").textContent = formatClock(payload.timestamp);
      entry.querySelector(".log-level").textContent = LOG_LEVELS[level];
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
    updateDashboardRecent();
  }

  function handleClearLog() {
    els.logList.replaceChildren();
    state.recentLogs = [];
    updateLogMeta();
    updateDashboardRecent();
  }

  function updateLogMeta() {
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
    if (!els.dashboardRecent) {
      return;
    }
    const container = els.dashboardRecent;
    container.replaceChildren();
    const entries = state.recentLogs.slice(-6).reverse();
    if (entries.length === 0) {
      const empty = document.createElement("p");
      empty.className = "recent-empty";
      empty.textContent = "Sin actividad reciente.";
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
    els.fatalMessage.textContent = String(message || "Error desconocido.");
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
    close.setAttribute("aria-label", "Cerrar aviso");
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

  function normalizeError(error) {
    if (typeof error === "string") {
      return error.trim() || "Ocurrió un error inesperado.";
    }
    if (error && typeof error.message === "string") {
      return error.message.trim() || "Ocurrió un error inesperado.";
    }
    try {
      const text = JSON.stringify(error);
      return text && text !== "{}" ? text : "Ocurrió un error inesperado.";
    } catch (_error) {
      return "Ocurrió un error inesperado.";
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
      return `${scaled.toLocaleString("es-ES", { maximumFractionDigits: index === 0 ? 0 : 1 })} ${units[index]}`;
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
      return date.toLocaleTimeString("es-ES", {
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
    updateAddButton();
    syncQueueView();
    updateLogMeta();
    updateDashboardRecent();
  }

  init().catch((error) => {
    showFatal(`Error inesperado al iniciar la interfaz: ${normalizeError(error)}`);
  });
})();

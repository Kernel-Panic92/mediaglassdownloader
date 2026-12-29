//! Mini-reproductor Quick-Play de MediaGlass (Issue #9).
//! Controla la barra de audio persistente y el visor rapido de video/imagenes.
//! Usa 100% DOM API, sin insertar HTML dinámico ni dependencias externas.
(() => {
  "use strict";

  const TAURI = window.__TAURI__;
  const invoke =
    TAURI && TAURI.core && typeof TAURI.core.invoke === "function"
      ? TAURI.core.invoke.bind(TAURI.core)
      : null;
  const VOLUME_KEY = "mediaglass.player.volume";

  function tr(key, vars) {
    const i18n = window.MediaGlassI18n;
    if (i18n && typeof i18n.t === "function") {
      return i18n.t(key, vars);
    }
    if (typeof window.t === "function") {
      return window.t(key, vars);
    }
    return key;
  }

  const els = {};
  let options = {
    onError: () => {},
    openExternal: () => {},
  };
  let initialized = false;
  let errorShown = false;

  const audioState = {
    taskId: null,
    media: null,
    queue: [],
    baseQueue: [],
    index: -1,
    requestToken: 0,
    navToken: 0,
    shuffle: false,
    repeat: "none",
  };

  const previewState = {
    open: false,
    taskId: null,
    media: null,
    lastFocus: null,
  };

  function cacheElements() {
    const ids = [
      "mini-player",
      "mini-player-title",
      "mini-player-meta",
      "mini-player-prev",
      "mini-player-play",
      "mini-player-play-icon",
      "mini-player-pause-icon",
      "mini-player-next",
      "mini-player-shuffle",
      "mini-player-repeat",
      "mini-player-repeat-one",
      "mini-player-current",
      "mini-player-seek",
      "mini-player-duration",
      "mini-player-volume",
      "mini-player-close",
      "mini-player-audio",
      "media-preview-modal",
      "media-preview-kind",
      "media-preview-title",
      "media-preview-file",
      "media-preview-close",
      "media-preview-video",
      "media-preview-image",
      "media-preview-open",
    ];
    for (const id of ids) {
      const camel = id.replace(/-([a-z])/g, (_match, letter) => letter.toUpperCase());
      els[camel] = document.getElementById(id);
    }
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

  function formatTime(seconds) {
    const value = Number(seconds);
    if (!Number.isFinite(value) || value <= 0) {
      return "0:00";
    }
    const total = Math.floor(value);
    const hours = Math.floor(total / 3600);
    const minutes = Math.floor((total % 3600) / 60);
    const secs = total % 60;
    if (hours > 0) {
      return hours + ":" + String(minutes).padStart(2, "0") + ":" + String(secs).padStart(2, "0");
    }
    return minutes + ":" + String(secs).padStart(2, "0");
  }

  function restoreVolume() {
    let volume = 1;
    try {
      const raw = window.localStorage.getItem(VOLUME_KEY);
      const parsed = raw === null ? NaN : Number(raw);
      if (Number.isFinite(parsed)) {
        volume = Math.max(0, Math.min(1, parsed));
      }
    } catch (_error) {
      volume = 1;
    }
    applyVolume(volume, false);
  }

  function applyVolume(volume, persist) {
    const clamped = Math.max(0, Math.min(1, Number.isFinite(volume) ? volume : 1));
    if (els.miniPlayerAudio) {
      els.miniPlayerAudio.volume = clamped;
    }
    if (els.miniPlayerVolume) {
      els.miniPlayerVolume.value = String(Math.round(clamped * 100));
    }
    if (persist) {
      try {
        window.localStorage.setItem(VOLUME_KEY, String(clamped));
      } catch (_error) {
        // localStorage puede no estar disponible; el volumen sigue en memoria.
      }
    }
  }

  function kindLabel(kind) {
    if (kind === "video") {
      return tr("player.kindVideo");
    }
    if (kind === "image") {
      return tr("player.kindImage");
    }
    return tr("player.kindAudio");
  }

  function updateAudioMeta() {
    if (!audioState.media) {
      setText(els.miniPlayerMeta, "");
      return;
    }
    const parts = [];
    if (audioState.queue.length > 1 && audioState.index >= 0) {
      parts.push(
        tr("player.audioPosition", {
          current: audioState.index + 1,
          total: audioState.queue.length,
        })
      );
    }
    if (audioState.media.fileName) {
      parts.push(audioState.media.fileName);
    }
    setText(els.miniPlayerMeta, parts.join(" · "));
  }

  function updatePlayState() {
    const audio = els.miniPlayerAudio;
    const playing = Boolean(audio && !audio.paused && !audio.ended && audio.readyState > 2);
    setHidden(els.miniPlayerPlayIcon, playing);
    setHidden(els.miniPlayerPauseIcon, !playing);
    if (els.miniPlayer) {
      els.miniPlayer.classList.toggle("is-playing", playing);
    }
    if (els.miniPlayerPlay) {
      setAttr(
        els.miniPlayerPlay,
        "aria-label",
        playing ? tr("player.pause") || tr("player.playPause") : tr("player.playPause")
      );
    }
  }

  function reportError(message, force) {
    if (errorShown && !force) {
      return;
    }
    errorShown = true;
    if (options && typeof options.onError === "function") {
      options.onError(message);
    }
  }

  function releaseAudioSource() {
    const audio = els.miniPlayerAudio;
    if (!audio) {
      return;
    }
    try {
      audio.pause();
    } catch (_error) {
      // Ignorar errores al pausar un recurso ya liberado.
    }
    audio.removeAttribute("src");
    while (audio.firstChild) {
      audio.removeChild(audio.firstChild);
    }
    try {
      audio.load();
    } catch (_error) {
      // Algunos WebView no permiten load() tras removeAttribute; el recurso ya quedó libre.
    }
  }

  function normalizeQueue(queueIds, currentId) {
    const queue = [];
    if (Array.isArray(queueIds)) {
      for (const id of queueIds) {
        if (typeof id === "string" && id && !queue.includes(id)) {
          queue.push(id);
        }
      }
    }
    if (currentId && !queue.includes(currentId)) {
      queue.unshift(currentId);
    }
    return queue;
  }

  function shuffleArrayInPlace(items) {
    for (let index = items.length - 1; index > 0; index -= 1) {
      const target = Math.floor(Math.random() * (index + 1));
      const temporary = items[index];
      items[index] = items[target];
      items[target] = temporary;
    }
    return items;
  }

  function shuffleQueueWithCurrent(baseQueue, currentId) {
    const rest = baseQueue.filter((id) => id !== currentId);
    shuffleArrayInPlace(rest);
    if (currentId && baseQueue.includes(currentId)) {
      return [currentId, ...rest];
    }
    return rest;
  }

  function parseOpenOptions(queueOrOptions) {
    if (Array.isArray(queueOrOptions)) {
      return { queueIds: queueOrOptions, shuffle: undefined };
    }
    if (queueOrOptions && typeof queueOrOptions === "object") {
      const queue = Array.isArray(queueOrOptions.queue)
        ? queueOrOptions.queue
        : Array.isArray(queueOrOptions.ids)
          ? queueOrOptions.ids
          : Array.isArray(queueOrOptions.queueIds)
            ? queueOrOptions.queueIds
            : null;
      return {
        queueIds: queue,
        shuffle:
          typeof queueOrOptions.shuffle === "boolean" ? queueOrOptions.shuffle : undefined,
      };
    }
    return { queueIds: null, shuffle: undefined };
  }

  function updateNavigationButtons() {
    const canNavigate = audioState.queue.length > 1;
    if (els.miniPlayerPrev) {
      els.miniPlayerPrev.disabled = !canNavigate;
    }
    if (els.miniPlayerNext) {
      els.miniPlayerNext.disabled = !canNavigate;
    }
  }

  function updatePlaybackModeUi() {
    if (els.miniPlayerShuffle) {
      const active = Boolean(audioState.shuffle);
      setAttr(els.miniPlayerShuffle, "aria-pressed", active ? "true" : "false");
      els.miniPlayerShuffle.classList.toggle("is-active", active);
      const label = tr(active ? "player.shuffleOnTitle" : "player.shuffleOffTitle");
      setAttr(els.miniPlayerShuffle, "aria-label", label);
      setAttr(els.miniPlayerShuffle, "title", label);
    }
    if (els.miniPlayerRepeat) {
      const mode = audioState.repeat;
      setAttr(els.miniPlayerRepeat, "data-repeat", mode);
      els.miniPlayerRepeat.classList.toggle("is-active", mode !== "none");
      const labelKey =
        mode === "all"
          ? "player.repeatAllTitle"
          : mode === "one"
            ? "player.repeatOneTitle"
            : "player.repeatNoneTitle";
      const label = tr(labelKey);
      setAttr(els.miniPlayerRepeat, "aria-label", label);
      setAttr(els.miniPlayerRepeat, "title", label);
      if (els.miniPlayerRepeatOne) {
        setHidden(els.miniPlayerRepeatOne, mode !== "one");
      }
    }
  }

  function configureQueueQueue(queueIds, currentId, shuffleOption) {
    const base = normalizeQueue(queueIds, currentId);
    if (typeof shuffleOption === "boolean") {
      audioState.shuffle = shuffleOption;
    }
    audioState.baseQueue = base;
    audioState.queue = audioState.shuffle
      ? shuffleQueueWithCurrent(base, currentId)
      : base.slice();
  }

  function startAudioMedia(media, queueIds, forcedIndex, modeOptions) {
    if (!els.miniPlayer || !els.miniPlayerAudio) {
      return;
    }
    const opts = modeOptions && typeof modeOptions === "object" ? modeOptions : {};
    errorShown = false;
    if (!opts.preserveQueue) {
      if (Array.isArray(queueIds)) {
        configureQueueQueue(queueIds, media.taskId, opts.shuffle);
        let index = Number.isInteger(forcedIndex)
          ? forcedIndex
          : audioState.queue.indexOf(media.taskId);
        if (index < 0 || index >= audioState.queue.length) {
          index = Math.max(0, audioState.queue.indexOf(media.taskId));
        }
        audioState.index = index;
      } else if (!audioState.queue.includes(media.taskId)) {
        if (typeof opts.shuffle === "boolean") {
          audioState.shuffle = opts.shuffle;
        }
        const base = normalizeQueue([], media.taskId);
        audioState.baseQueue = base;
        audioState.queue = base.slice();
        audioState.index = 0;
      } else {
        if (typeof opts.shuffle === "boolean" && opts.shuffle !== audioState.shuffle) {
          audioState.shuffle = opts.shuffle;
          if (audioState.shuffle) {
            const base = audioState.baseQueue.includes(media.taskId)
              ? audioState.baseQueue
              : audioState.queue;
            audioState.queue = shuffleQueueWithCurrent(base, media.taskId);
          } else if (audioState.baseQueue.length) {
            audioState.queue = audioState.baseQueue.slice();
          }
        }
        let index = Number.isInteger(forcedIndex)
          ? forcedIndex
          : audioState.queue.indexOf(media.taskId);
        if (index < 0) {
          index = Math.max(0, audioState.queue.indexOf(media.taskId));
        }
        audioState.index = index;
      }
    } else {
      audioState.index = Number.isInteger(forcedIndex)
        ? forcedIndex
        : Math.max(0, audioState.queue.indexOf(media.taskId));
    }
    audioState.taskId = media.taskId;
    audioState.media = media;

    setText(els.miniPlayerTitle, media.title || media.fileName || "");
    setAttr(els.miniPlayerTitle, "title", media.title || media.fileName || "");
    updateAudioMeta();
    setText(els.miniPlayerCurrent, "0:00");
    setText(els.miniPlayerDuration, "0:00");
    if (els.miniPlayerSeek) {
      els.miniPlayerSeek.value = "0";
      els.miniPlayerSeek.disabled = false;
    }
    updateNavigationButtons();
    updatePlaybackModeUi();

    releaseAudioSource();
    els.miniPlayerAudio.src = media.url;
    els.miniPlayerAudio.load();
    updatePlayState();
    setHidden(els.miniPlayer, false);

    const playPromise = els.miniPlayerAudio.play();
    if (playPromise && typeof playPromise.catch === "function") {
      playPromise.catch(() => {
        updatePlayState();
      });
    }
  }

  async function fetchMedia(taskId) {
    if (!invoke) {
      throw new Error("MediaGlass API no disponible");
    }
    if (typeof taskId === "string" && taskId.startsWith("library:")) {
      const relativePath = taskId.slice("library:".length);
      const media = await invoke("read_library_media_preview", { relativePath });
      if (!media || typeof media !== "object" || typeof media.url !== "string") {
        throw new Error("Recurso multimedia inválido");
      }
      return { ...media, taskId };
    }
    const media = await invoke("get_playable_media", { taskId });
    if (!media || typeof media !== "object" || typeof media.url !== "string") {
      throw new Error("Recurso multimedia inválido");
    }
    return media;
  }

  async function playNextAvailable(baseIndex, step, token) {
    const queue = audioState.queue;
    if (queue.length <= 1) {
      updatePlayState();
      return false;
    }
    const tried = new Set();
    if (Number.isInteger(baseIndex) && baseIndex >= 0 && baseIndex < queue.length) {
      tried.add(baseIndex);
    }
    for (let offset = 1; offset <= queue.length; offset += 1) {
      const index =
        step >= 0
          ? (baseIndex + offset) % queue.length
          : (baseIndex - offset + queue.length * 4) % queue.length;
      if (tried.has(index)) {
        continue;
      }
      tried.add(index);
      const id = queue[index];
      if (!id) {
        continue;
      }
      let media;
      try {
        media = await fetchMedia(id);
      } catch (_error) {
        if (token !== audioState.navToken) {
          return false;
        }
        reportError(tr("player.fileMissing"));
        continue;
      }
      if (token !== audioState.navToken) {
        return false;
      }
      if (media.mediaKind !== "audio") {
        continue;
      }
      startAudioMedia(media, null, index, { preserveQueue: true });
      return true;
    }
    reportError(tr("player.allTracksUnavailable"), true);
    updatePlayState();
    return false;
  }

  async function openTask(taskId, queueOrOptions) {
    if (typeof taskId !== "string" || !taskId.trim()) {
      return;
    }
    const currentId = taskId.trim();
    const parsed = parseOpenOptions(queueOrOptions);
    const hasQueue = Array.isArray(parsed.queueIds);
    const token = ++audioState.navToken;
    audioState.requestToken += 1;
    errorShown = false;
    if (hasQueue) {
      configureQueueQueue(parsed.queueIds, currentId, parsed.shuffle);
    }
    let media;
    try {
      media = await fetchMedia(currentId);
    } catch (_error) {
      if (token !== audioState.navToken) {
        return;
      }
      reportError(tr("player.fileMissing"));
      if (hasQueue) {
        const failedIndex = Math.max(0, audioState.queue.indexOf(currentId));
        await playNextAvailable(failedIndex, 1, token);
      } else if (audioState.queue.includes(currentId)) {
        audioState.baseQueue = audioState.baseQueue.includes(currentId)
          ? audioState.baseQueue
          : normalizeQueue(audioState.queue, currentId);
        const failedIndex = Math.max(0, audioState.queue.indexOf(currentId));
        await playNextAvailable(failedIndex, 1, token);
      }
      return;
    }
    if (token !== audioState.navToken) {
      return;
    }
    if (media.mediaKind === "audio") {
      if (!hasQueue) {
        if (!audioState.queue.includes(media.taskId)) {
          if (typeof parsed.shuffle === "boolean") {
            audioState.shuffle = parsed.shuffle;
          }
          const base = normalizeQueue([], media.taskId);
          audioState.baseQueue = base;
          audioState.queue = base.slice();
        } else if (typeof parsed.shuffle === "boolean" && parsed.shuffle !== audioState.shuffle) {
          audioState.shuffle = parsed.shuffle;
          if (audioState.shuffle) {
            const base = audioState.baseQueue.includes(media.taskId)
              ? audioState.baseQueue
              : audioState.queue;
            audioState.queue = shuffleQueueWithCurrent(base, media.taskId);
          } else if (audioState.baseQueue.length) {
            audioState.queue = audioState.baseQueue.slice();
          }
        }
      }
      const index = Math.max(0, audioState.queue.indexOf(media.taskId));
      startAudioMedia(media, null, index, { preserveQueue: true });
    } else {
      openPreviewMedia(media);
    }
  }

  async function playRelative(delta) {
    if (!audioState.taskId || audioState.queue.length <= 1) {
      return;
    }
    const token = ++audioState.navToken;
    errorShown = false;
    const baseIndex = audioState.index >= 0 ? audioState.index : 0;
    await playNextAvailable(baseIndex, delta, token);
  }

  function toggleShuffleMode() {
    audioState.shuffle = !audioState.shuffle;
    if (audioState.taskId && audioState.queue.length > 1) {
      const currentId = audioState.taskId;
      if (audioState.shuffle) {
        const base = audioState.baseQueue.includes(currentId)
          ? audioState.baseQueue.slice()
          : audioState.queue.slice();
        audioState.baseQueue = normalizeQueue(base, currentId);
        audioState.queue = shuffleQueueWithCurrent(audioState.baseQueue, currentId);
        audioState.index = 0;
      } else if (audioState.baseQueue.length) {
        audioState.queue = audioState.baseQueue.slice();
        const index = audioState.queue.indexOf(currentId);
        audioState.index = index >= 0 ? index : 0;
      }
    }
    updatePlaybackModeUi();
    updateAudioMeta();
    updateNavigationButtons();
  }

  function cycleRepeatMode() {
    audioState.repeat =
      audioState.repeat === "none" ? "all" : audioState.repeat === "all" ? "one" : "none";
    updatePlaybackModeUi();
  }

  async function togglePlay() {
    const audio = els.miniPlayerAudio;
    if (!audio || !audioState.taskId) {
      return;
    }
    if (audio.paused) {
      try {
        await audio.play();
      } catch (_error) {
        updatePlayState();
      }
    } else {
      audio.pause();
    }
  }

  function closeAudio() {
    if (!audioState.taskId && (!els.miniPlayer || els.miniPlayer.hidden)) {
      return false;
    }
    audioState.navToken += 1;
    audioState.requestToken += 1;
    audioState.taskId = null;
    audioState.media = null;
    audioState.queue = [];
    audioState.baseQueue = [];
    audioState.index = -1;
    releaseAudioSource();
    updateNavigationButtons();
    setText(els.miniPlayerTitle, "");
    setAttr(els.miniPlayerTitle, "title", "");
    setText(els.miniPlayerMeta, "");
    setText(els.miniPlayerCurrent, "0:00");
    setText(els.miniPlayerDuration, "0:00");
    if (els.miniPlayerSeek) {
      els.miniPlayerSeek.value = "0";
    }
    setHidden(els.miniPlayer, true);
    if (els.miniPlayer) {
      els.miniPlayer.classList.remove("is-playing");
    }
    updatePlayState();
    return true;
  }

  function releasePreviewMedia() {
    if (els.mediaPreviewVideo) {
      try {
        els.mediaPreviewVideo.pause();
      } catch (_error) {
        // Ignorar.
      }
      els.mediaPreviewVideo.removeAttribute("src");
      while (els.mediaPreviewVideo.firstChild) {
        els.mediaPreviewVideo.removeChild(els.mediaPreviewVideo.firstChild);
      }
      try {
        els.mediaPreviewVideo.load();
      } catch (_error) {
        // Ignorar.
      }
      setHidden(els.mediaPreviewVideo, true);
    }
    if (els.mediaPreviewImage) {
      els.mediaPreviewImage.removeAttribute("src");
      els.mediaPreviewImage.alt = "";
      setHidden(els.mediaPreviewImage, true);
    }
  }

  function openPreviewMedia(media) {
    if (!els.mediaPreviewModal) {
      return;
    }
    errorShown = false;
    releasePreviewMedia();
    previewState.open = true;
    previewState.taskId = media.taskId;
    previewState.media = media;
    previewState.lastFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    setText(els.mediaPreviewKind, kindLabel(media.mediaKind));
    setText(els.mediaPreviewTitle, media.title || media.fileName || "");
    setAttr(els.mediaPreviewTitle, "title", media.title || media.fileName || "");
    setText(els.mediaPreviewFile, media.fileName || "");
    setAttr(els.mediaPreviewFile, "title", media.fileName || "");

    if (media.mediaKind === "video") {
      if (els.miniPlayerAudio && !els.miniPlayerAudio.paused) {
        els.miniPlayerAudio.pause();
      }
      els.mediaPreviewVideo.src = media.url;
      els.mediaPreviewVideo.load();
      setHidden(els.mediaPreviewVideo, false);
      const playPromise = els.mediaPreviewVideo.play();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch(() => {});
      }
    } else {
      els.mediaPreviewImage.src = media.url;
      els.mediaPreviewImage.alt = media.title || media.fileName || "";
      setHidden(els.mediaPreviewImage, false);
    }
    setHidden(els.mediaPreviewModal, false);
    window.requestAnimationFrame(() => {
      if (els.mediaPreviewClose && previewState.open) {
        els.mediaPreviewClose.focus();
      }
    });
  }

  function closePreview() {
    if (!previewState.open && (!els.mediaPreviewModal || els.mediaPreviewModal.hidden)) {
      return false;
    }
    previewState.open = false;
    releasePreviewMedia();
    setText(els.mediaPreviewKind, "");
    setText(els.mediaPreviewTitle, "");
    setAttr(els.mediaPreviewTitle, "title", "");
    setText(els.mediaPreviewFile, "");
    setAttr(els.mediaPreviewFile, "title", "");
    if (els.mediaPreviewModal) {
      els.mediaPreviewModal.hidden = true;
    }
    const lastFocus = previewState.lastFocus;
    previewState.lastFocus = null;
    previewState.taskId = null;
    previewState.media = null;
    if (lastFocus && lastFocus.isConnected && typeof lastFocus.focus === "function") {
      lastFocus.focus();
    }
    return true;
  }

  function handleAudioError() {
    if (!audioState.taskId || !els.miniPlayerAudio) {
      return;
    }
    if (!els.miniPlayerAudio.getAttribute("src")) {
      return;
    }
    reportError(tr("player.playbackError"));
    updatePlayState();
  }

  function handlePreviewError() {
    if (!previewState.open) {
      return;
    }
    const videoActive = els.mediaPreviewVideo && !els.mediaPreviewVideo.hidden;
    const imageActive = els.mediaPreviewImage && !els.mediaPreviewImage.hidden;
    if (
      (videoActive && els.mediaPreviewVideo.getAttribute("src")) ||
      (imageActive && els.mediaPreviewImage.getAttribute("src"))
    ) {
      reportError(tr("player.playbackError"));
    }
  }

  function bindEvents() {
    if (els.miniPlayerPlay) {
      els.miniPlayerPlay.addEventListener("click", () => {
        void togglePlay();
      });
    }
    if (els.miniPlayerPrev) {
      els.miniPlayerPrev.addEventListener("click", () => {
        void playRelative(-1);
      });
    }
    if (els.miniPlayerNext) {
      els.miniPlayerNext.addEventListener("click", () => {
        void playRelative(1);
      });
    }
    if (els.miniPlayerShuffle) {
      els.miniPlayerShuffle.addEventListener("click", () => {
        toggleShuffleMode();
      });
    }
    if (els.miniPlayerRepeat) {
      els.miniPlayerRepeat.addEventListener("click", () => {
        cycleRepeatMode();
      });
    }
    if (els.miniPlayerClose) {
      els.miniPlayerClose.addEventListener("click", () => {
        closeAudio();
      });
    }
    if (els.miniPlayerVolume) {
      els.miniPlayerVolume.addEventListener("input", () => {
        applyVolume(Number(els.miniPlayerVolume.value) / 100, true);
      });
    }
    if (els.miniPlayerSeek) {
      els.miniPlayerSeek.addEventListener("input", () => {
        const audio = els.miniPlayerAudio;
        const duration = Number(audio && audio.duration);
        if (!audio || !Number.isFinite(duration) || duration <= 0) {
          return;
        }
        const ratio = Math.max(0, Math.min(1, Number(els.miniPlayerSeek.value) / 1000));
        audio.currentTime = ratio * duration;
        setText(els.miniPlayerCurrent, formatTime(audio.currentTime));
      });
    }
    const audio = els.miniPlayerAudio;
    if (audio) {
      audio.addEventListener("play", updatePlayState);
      audio.addEventListener("pause", updatePlayState);
      audio.addEventListener("playing", updatePlayState);
      audio.addEventListener("ended", () => {
        updatePlayState();
        if (audioState.repeat === "one") {
          audio.currentTime = 0;
          const replay = audio.play();
          if (replay && typeof replay.catch === "function") {
            replay.catch(() => {
              updatePlayState();
            });
          }
          return;
        }
        if (audioState.queue.length > 1) {
          if (audioState.repeat === "none" && audioState.index >= audioState.queue.length - 1) {
            updatePlayState();
            return;
          }
          const token = ++audioState.navToken;
          errorShown = false;
          void playNextAvailable(audioState.index, 1, token);
        }
      });
      audio.addEventListener("loadedmetadata", () => {
        const duration = Number(audio.duration);
        if (Number.isFinite(duration) && duration > 0) {
          setText(els.miniPlayerDuration, formatTime(duration));
        }
      });
      audio.addEventListener("durationchange", () => {
        const duration = Number(audio.duration);
        if (Number.isFinite(duration) && duration > 0) {
          setText(els.miniPlayerDuration, formatTime(duration));
        }
      });
      audio.addEventListener("timeupdate", () => {
        const current = Number(audio.currentTime) || 0;
        const duration = Number(audio.duration);
        setText(els.miniPlayerCurrent, formatTime(current));
        if (Number.isFinite(duration) && duration > 0 && els.miniPlayerSeek) {
          els.miniPlayerSeek.value = String(Math.round((current / duration) * 1000));
        }
      });
      audio.addEventListener("error", handleAudioError);
    }
    if (els.mediaPreviewClose) {
      els.mediaPreviewClose.addEventListener("click", () => {
        closePreview();
      });
    }
    if (els.mediaPreviewModal) {
      els.mediaPreviewModal.addEventListener("click", (event) => {
        if (event.target === els.mediaPreviewModal) {
          closePreview();
        }
      });
    }
    if (els.mediaPreviewOpen) {
      els.mediaPreviewOpen.addEventListener("click", () => {
        if (
          previewState.taskId &&
          options &&
          typeof options.openExternal === "function"
        ) {
          options.openExternal(previewState.taskId);
        }
      });
    }
    if (els.mediaPreviewVideo) {
      els.mediaPreviewVideo.addEventListener("error", handlePreviewError);
    }
    if (els.mediaPreviewImage) {
      els.mediaPreviewImage.addEventListener("error", handlePreviewError);
    }
  }

  function refreshTranslations() {
    if (audioState.media) {
      updateAudioMeta();
      updatePlayState();
    }
    updatePlaybackModeUi();
    if (previewState.media) {
      setText(els.mediaPreviewKind, kindLabel(previewState.media.mediaKind));
    }
  }

  function closePreviewIfOpen() {
    return previewState.open ? closePreview() : false;
  }

  function closeAudioIfOpen() {
    if (!els.miniPlayer || els.miniPlayer.hidden) {
      return false;
    }
    return closeAudio();
  }

  function handleSpace(event) {
    if (!audioState.taskId || previewState.open || event.defaultPrevented) {
      return false;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) {
      return false;
    }
    if (event.key !== " " && event.code !== "Space") {
      return false;
    }
    const target = event.target;
    if (target instanceof Element) {
      const tag = target.tagName;
      if (
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        tag === "BUTTON" ||
        tag === "A" ||
        target.isContentEditable
      ) {
        return false;
      }
    }
    event.preventDefault();
    void togglePlay();
    return true;
  }

  function init(callbacks) {
    options = Object.assign(
      { onError: () => {}, openExternal: () => {} },
      callbacks && typeof callbacks === "object" ? callbacks : {}
    );
    if (initialized) {
      return true;
    }
    cacheElements();
    if (!els.miniPlayer || !els.miniPlayerAudio || !els.mediaPreviewModal) {
      return false;
    }
    bindEvents();
    restoreVolume();
    updatePlaybackModeUi();
    updateNavigationButtons();
    initialized = true;
    return true;
  }

  window.MediaGlassPlayer = {
    init,
    openTask,
    closeAudio,
    closeAudioIfOpen,
    closePreview,
    closePreviewIfOpen,
    refreshTranslations,
    handleSpace,
    isAudioOpen: () => Boolean(audioState.taskId && els.miniPlayer && !els.miniPlayer.hidden),
    isPreviewOpen: () => previewState.open,
  };
})();

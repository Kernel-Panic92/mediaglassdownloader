//! Motor i18n minimalista para MediaGlass (ES/EN, sin dependencias externas).
//! Carga diccionarios locales vía fetch (mismo origen, compatible con CSP)
//! y traduce usando textContent/setAttribute; nunca usa innerHTML.
(() => {
  "use strict";

  const SUPPORTED = ["es", "en"];
  const FALLBACK = "en";
  const cache = new Map();
  const listeners = new Set();
  let currentLocale = FALLBACK;
  let currentDict = null;
  let fallbackDict = null;

  function normalizeCandidate(value) {
    const raw = String(value || "")
      .trim()
      .toLowerCase()
      .replace(/_/g, "-");
    if (!raw) {
      return null;
    }
    if (raw === "es" || raw.startsWith("es-")) {
      return "es";
    }
    if (raw === "en" || raw.startsWith("en-")) {
      return "en";
    }
    return null;
  }

  function detectSystemLocale() {
    const candidates = [];
    if (Array.isArray(navigator.languages)) {
      candidates.push(...navigator.languages);
    }
    if (navigator.language) {
      candidates.push(navigator.language);
    }
    for (const candidate of candidates) {
      const locale = normalizeCandidate(candidate);
      if (locale) {
        return locale;
      }
    }
    return FALLBACK;
  }

  function resolveLocale(setting) {
    const raw = String(setting || "auto")
      .trim()
      .toLowerCase();
    if (raw === "auto") {
      return detectSystemLocale();
    }
    return normalizeCandidate(raw) || detectSystemLocale();
  }

  function lookup(dict, key) {
    if (!dict) {
      return undefined;
    }
    let node = dict;
    for (const part of String(key).split(".")) {
      if (
        !node ||
        typeof node !== "object" ||
        !Object.prototype.hasOwnProperty.call(node, part)
      ) {
        return undefined;
      }
      node = node[part];
    }
    return typeof node === "string" ? node : undefined;
  }

  function interpolate(template, vars) {
    if (!vars || typeof vars !== "object") {
      return template;
    }
    return template.replace(/\{(\w+)\}/g, (match, name) =>
      Object.prototype.hasOwnProperty.call(vars, name) ? String(vars[name]) : match
    );
  }

  function loadDictionary(locale) {
    if (cache.has(locale)) {
      return Promise.resolve(cache.get(locale));
    }
    return fetch("locales/" + locale + ".json", { cache: "no-store" })
      .then((response) => {
        if (!response.ok) {
          throw new Error("No se pudo cargar el idioma '" + locale + "'.");
        }
        return response.json();
      })
      .then((dict) => {
        cache.set(locale, dict);
        return dict;
      });
  }

  function t(key, vars) {
    const value =
      lookup(currentDict, key) ?? lookup(fallbackDict, key) ?? String(key);
    return interpolate(value, vars);
  }

  function applyTranslations(root = document) {
    if (!root || typeof root.querySelectorAll !== "function") {
      return;
    }
    const mappings = [
      ["data-i18n", null],
      ["data-i18n-placeholder", "placeholder"],
      ["data-i18n-title", "title"],
      ["data-i18n-aria", "aria-label"],
    ];
    for (const [attribute, targetAttribute] of mappings) {
      for (const element of root.querySelectorAll("[" + attribute + "]")) {
        const key = element.getAttribute(attribute);
        if (!key) {
          continue;
        }
        const translated = t(key);
        if (targetAttribute) {
          if (element.getAttribute(targetAttribute) !== translated) {
            element.setAttribute(targetAttribute, translated);
          }
        } else if (element.textContent !== translated) {
          element.textContent = translated;
        }
      }
    }
    // Los <template> no forman parte del árbol activo: se traducen también
    // para que los clones futuros (tareas, lotes, registros) nazcan localizados.
    for (const template of root.querySelectorAll("template")) {
      if (template.content) {
        applyTranslations(template.content);
      }
    }
  }

  async function ensureFallback() {
    if (!fallbackDict) {
      fallbackDict = await loadDictionary(FALLBACK);
    }
  }

  async function setLocale(setting) {
    const locale = resolveLocale(setting);
    const [primary] = await Promise.all([
      loadDictionary(locale),
      ensureFallback(),
    ]);
    currentLocale = locale;
    currentDict = primary;
    applyTranslations(document);
    for (const listener of Array.from(listeners)) {
      try {
        listener(locale);
      } catch (_error) {
        // Un listener defectuoso no debe romper el cambio de idioma.
      }
    }
    return locale;
  }

  async function initI18n(setting = "auto") {
    return setLocale(setting);
  }

  function getLocale() {
    return currentLocale;
  }

  function getSettingLocale(setting) {
    return resolveLocale(setting);
  }

  function onChange(listener) {
    if (typeof listener === "function") {
      listeners.add(listener);
    }
    return () => listeners.delete(listener);
  }

  function hasKey(key) {
    return lookup(currentDict, key) !== undefined || lookup(fallbackDict, key) !== undefined;
  }

  window.MediaGlassI18n = {
    initI18n,
    setLocale,
    t,
    applyTranslations,
    resolveLocale,
    getSettingLocale,
    getLocale,
    onChange,
    hasKey,
    supported: SUPPORTED,
  };
  window.initI18n = initI18n;
  window.setLocale = setLocale;
  window.t = t;
  window.applyTranslations = applyTranslations;
})();

<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="Logotipo de MediaGlass" width="120" height="120" />

# MediaGlass

**Descargador ultraligero para Windows con interfaz Liquid Glass Pro, descargas resilientes y actualizaciones firmadas criptográficamente.**

🌐 [English](README.md) | **Español**

[![Última versión v1.2.0](https://img.shields.io/github/v/release/Kernel-Panic92/mediaglassdownloader?style=for-the-badge&label=%C3%9Altima%20versi%C3%B3n&labelColor=1C1C1E&color=007AFF)](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest)
[![Licencia: GPL-3.0](https://img.shields.io/badge/Licencia-GPL--3.0-007AFF?style=for-the-badge&labelColor=1C1C1E)](LICENSE)
[![Plataforma: Windows 10/11](https://img.shields.io/badge/Plataforma-Windows%2010%2F11-007AFF?style=for-the-badge&labelColor=1C1C1E)](#instalación)
[![Construido con Rust + Tauri v2](https://img.shields.io/badge/Construido%20con-Rust%20%2B%20Tauri%20v2-007AFF?style=for-the-badge&labelColor=1C1C1E)](#desarrollo-compilar-desde-el-código-fuente)
[![Descargas](https://img.shields.io/github/downloads/Kernel-Panic92/mediaglassdownloader/total?style=for-the-badge&label=Descargas&labelColor=1C1C1E&color=007AFF)](https://github.com/Kernel-Panic92/mediaglassdownloader/releases)
[![Apoyo voluntario: Ko-fi](https://img.shields.io/badge/Apoyo%20voluntario-Ko--fi-FF5E5B?style=for-the-badge&logo=kofi&logoColor=white&labelColor=1C1C1E)](https://ko-fi.com/MediaGlassDownloaderMGD)

</div>

## 🖼️ Interfaz

<div align="center">

<img src="docs/screenshots/v1.2-downloads-player.png" alt="Vista de Descargas de MediaGlass en modo oscuro con el Mini-reproductor Quick-Play" width="100%" />

</div>

| Dashboard · Claro | Búsqueda en Omnibar · Oscuro | Capturador con selección múltiple · Oscuro |
| :---: | :---: | :---: |
| ![Dashboard con gráfica de velocidad y métricas activas](docs/screenshots/v1.2-dashboard-compact.png) | ![Resultados de búsqueda integrada en el Omnibar con miniaturas y duración](docs/screenshots/v1.2-omnibar-search.png) | ![Capturador con selección múltiple y paquetes en Modo Audio](docs/screenshots/v1.2-grabber-audio.png) |

---

## ✨ Características

| Característica | Qué ofrece |
| --- | --- |
| **Interfaz Liquid Glass Pro** | Diseño nativo para Windows 10/11 con paleta neutra grafito/alabastro, un único acento azul sistema, tipografía del sistema con cifras tabulares, Mica en Windows 11 con Acrylic de respaldo, modo claro/oscuro automático, sidebar de 220 px con modo compacto de 68 px solo iconos, Omnibar en la cabecera, filas planas, paginación por filas visibles, acciones fantasma, barras de progreso de 3 px y toasts discretos. |
| **Motor de descargas resiliente** | Streaming a archivos `.part` con reanudación `HTTP Range` (206/200/416), reintentos con backoff exponencial (2 s, 4 s, 8 s), renombrado atómico al finalizar, pausa/reanudación entre bloques, concurrencia configurable (1–4) y límite de ancho de banda opcional. |
| **Descargas multiplataforma** | Proveedores nativos para Pixiv, X / Twitter, sitios compatibles con yt-dlp, file hosters y archivos directos HTTP/HTTPS, con subcarpetas por plataforma, nombres de archivo seguros, soporte de popups OAuth y perfiles de Pixiv resilientes (pausas de cortesía, backoff ante `HTTP 429` y conservación de resultados parciales). |
| **Modo Audio (sin DRM)** | Descargas solo de audio en plataformas abiertas con **MP3, M4A, Opus o FLAC**, calidad de bitrate seleccionable, metadatos incrustados y carátula. Sin elusión de DRM ni bloatware de biblioteca musical. |
| **Mini-reproductor Quick-Play** | Barra de audio persistente Liquid Glass con play/pausa, progreso interactivo, tiempo actual/total, volumen, anterior/siguiente entre los audios completados visibles y atajos `Space`/`Esc`. Un modal Quick-Look ligero previsualiza video, imágenes y GIF descargados con elementos nativos de WebView2, acción para abrir en el reproductor predeterminado y limpieza completa de recursos al cerrar. |
| **Búsqueda en Omnibar** | Búsqueda integrada de YouTube y SoundCloud desde el Omnibar de la cabecera con miniaturas, subidor, duración y acciones de un clic **Audio**, **Video** o **Capturador**. El estado de búsqueda está totalmente desacoplado del filtro local de Descargas. |
| **Caché local de miniaturas** | Caché local seguro frente a SSRF, respaldado en disco, con vistas previas en Descargas, Capturador y Búsqueda, carga diferida solo para filas visibles y limpieza automática de memoria al desmontar filas. |
| **Optimización de RAM para colas masivas** | Eventos IPC incrementales `task-delta` con solo las tareas cambiadas (coalescidas con throttle de ~250 ms) que actualizan el `Map` del frontend in-place; los snapshots completos `queue-updated` quedan reservados para cambios masivos y con debounce. La paginación y el tope de filas DOM mantienen fluidas colas de 30 000+ tareas. |
| **Enrutamiento inteligente de URLs** | Enruta los enlaces primero por proveedores dedicados, luego con sondeo `HTTP HEAD` seguro para archivos directos y finalmente yt-dlp como respaldo, con validación HTTPS estricta, protección SSRF y mensajes amigables para URLs no soportadas. |
| **Capturador de enlaces** | Monitor de portapapeles opcional que captura enlaces compatibles como paquetes persistentes en lugar de descargarlos al instante. Selección múltiple con checkboxes, rangos con `Shift+clic` y **Seleccionar todos** para iniciar o eliminar en lote; edita título, carpeta, calidad y formato/bitrate de Modo Audio, expande archivos o limpia la lista. Los paquetes grandes permanecen colapsados por defecto y limitados a 80 filas DOM por página. |
| **Canales de actualización Estable/Beta** | Actualizaciones firmadas con verificación Minisign y selector en **Acerca de** para elegir **Estable** (`latest.json`) o **Beta** (`beta.json` desde la pre-release fija `beta`). Las builds beta se publican como pre-releases sin tocar `latest.json`; la CI valida cada manifiesto y firma antes de publicar. |
| **Interfaz bilingüe ES/EN** | Interfaz completa en español e inglés con detección automática del idioma del sistema (`auto` → `es-*` o respaldo `en`), cambio instantáneo en vivo desde **Configuración → Apariencia e Idioma**, preferencia persistente y menú de la bandeja del sistema traducido. Los diccionarios son JSON locales con paridad 100 % de claves, sin dependencias externas y compatibles con la CSP estricta. |
| **Credenciales en el Administrador de Credenciales de Windows** | Los tokens de Pixiv y las cookies de X (`pixiv_refresh_token`, `x_auth_token`, `x_ct0`) se guardan solo en el Administrador de Credenciales de Windows bajo `com.mediaglass.downloader`. Nunca se escriben en `config.json`, en el registro ni en el frontend; las credenciales heredadas en texto plano se migran y eliminan automáticamente. |
| **Cola inteligente y dashboard** | KPIs en tiempo real, gráfica de historial de velocidad, actividad reciente, resumen por plataforma, filtros persistentes, búsqueda local, selección múltiple con pausa/reanudación/cancelación/eliminación en lote, banner de análisis de enlaces en vivo con cancelación y confirmación segura con opción de borrar también los archivos descargados del disco. |

### Plataformas compatibles

- **Pixiv** — obras individuales, álbumes multipágina (`/artworks/ID`), perfiles completos (`/users/ID`) y animaciones **Ugoira** convertidas nativamente a GIF. Inicia sesión con OAuth 2.0 + PKCE en tu navegador, en la ventana integrada o con un `refresh_token` manual.
- **X / Twitter** — publicaciones individuales (`/status/ID`), perfiles completos y búsquedas (`/search?q=...`, incluidas las pestañas Latest/Media) con sesión iniciada (cookies `auth_token` / `ct0` manuales o importación de `cookies.txt` formato Netscape). La paginación segura se detiene con cursores repetidos o páginas sin medios nuevos.
- **yt-dlp multisitio** — YouTube (videos, Shorts y listas), TikTok, Instagram, Reddit, Twitch, Facebook, Vimeo, SoundCloud, Bandcamp, Bilibili, Kick, Pinterest y respaldo genérico para cualquier otro sitio compatible. Elige cookies del navegador, calidad (mejor MP4, 1080p, 720p, solo audio) y recibe mensajes de error claros.
- **File hosters** — MediaFire, Pixeldrain (archivos y álbumes), Gofile (carpetas con token de invitado), Google Drive y Dropbox, además de archivos **directos HTTP/HTTPS**.

---

## 📦 Instalación

> **Para usuarios habituales:** **no** necesitas Rust, Node.js, Tauri CLI ni `yt-dlp`. Descarga una versión lista para usar desde [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

| Build | Recomendado para | Notas |
| --- | --- | --- |
| **Instalador `.exe` (recomendado)** — `MediaGlass_1.2.0_x64-setup.exe` | La mayoría de usuarios | Instala MediaGlass y los accesos directos del menú Inicio, gestiona WebView2 si es necesario y habilita las **actualizaciones automáticas firmadas**. |
| **Portable `.exe`** — `MediaGlass-portable.exe` | Uso sin instalación / USB | Se ejecuta directamente sin instalar. La build portable **no** instala actualizaciones por sí sola; ofrece el enlace a GitHub Releases cuando hay una nueva versión disponible. |

**Requisitos:** Windows 10 u Windows 11 (64 bits) con Microsoft Edge WebView2. No hace falta ningún runtime adicional; `yt-dlp` se descarga bajo demanda y se verifica con sus checksums SHA-256 oficiales.

### Verifica tu descarga

Cada Release publica `SHA256SUMS.txt` junto al instalador, el ejecutable portable y `latest.json`. Tras descargar, calcula el hash en PowerShell y compáralo con la línea correspondiente:

```powershell
Get-FileHash .\MediaGlass_1.2.0_x64-setup.exe -Algorithm SHA256
# o también
certutil -hashfile .\MediaGlass_1.2.0_x64-setup.exe SHA256
```

Si el hash no coincide, no ejecutes el archivo y vuelve a descargarlo desde la [página oficial de Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

> [!IMPORTANT]
> **Actualizar desde v1.0.0 o v1.1.0:** esas compilaciones incluían una clave pública del actualizador incorrecta, así que instala **v1.1.1** manualmente una sola vez. A partir de v1.1.1 las actualizaciones en vivo firmadas funcionan con normalidad.

---

## 🔒 Privacidad (cero telemetría)

MediaGlass **no recolecta telemetría, analítica, identificadores ni datos personales**, y nunca envía información de uso a terceros. No hay cuentas, anuncios ni SDK de seguimiento.

| Dato | Dónde permanece |
| --- | --- |
| Ajustes, carpeta de destino, navegador de cookies de YouTube e idioma de la interfaz | `config.json` local en tu perfil de usuario de Windows |
| Cola de descargas y progreso | `queue.json` local |
| Paquetes del Capturador de enlaces | `linkgrabber.json` local |
| Tokens de Pixiv y cookies de X | **Administrador de Credenciales de Windows** (servicio `com.mediaglass.downloader`); nunca en configuración en texto plano |
| Monitor de portapapeles | Opcional y totalmente local; se puede desactivar en Configuración |
| Comprobación de actualizaciones | Solo lee metadatos públicos de GitHub Releases; no envía credenciales ni identificadores personales y se puede desactivar en Configuración |

Las descargas se conectan directamente a las plataformas que elijas. Nada pasa por un servidor de MediaGlass.

---

## ✍️ Política de Firma de Código (SignPath Foundation)

Free code signing provided by SignPath.io, certificate by SignPath Foundation. La firma de código gratuita está proporcionada por SignPath.io, con certificado de SignPath Foundation.

Windows SmartScreen puede mostrar temporalmente *«Windows protected your PC»* al ejecutar el instalador o el portable mientras se consolida la reputación de la firma. Antes de continuar, confirma que el archivo procede de la página oficial de [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest) y verifica su checksum SHA-256 con `SHA256SUMS.txt`. Solo omite el aviso después de comprobar la integridad del archivo.

---

## 🛡️ Seguridad (`SECURITY.md`)

Consulta la política de seguridad completa, las versiones soportadas, el proceso de divulgación coordinada y los tiempos de respuesta en **[SECURITY.md](SECURITY.md)**.

- **Reporta vulnerabilidades en privado** mediante [GitHub Security Advisories](https://github.com/Kernel-Panic92/mediaglassdownloader/security/advisories/new). **No** abras Issues públicos para problemas de seguridad.
- **CSP estricta y DOM seguro:** interfaz local, sin scripts ni manejadores inline, sin `innerHTML`, sin fuentes ni recursos externos.
- **Cadena de suministro endurecida:** las acciones de GitHub están fijadas a SHA completos, los permisos del workflow son mínimos, la CI verifica los checksums de la Release y [scripts/verify-updater-signature.mjs](scripts/verify-updater-signature.mjs) valida la firma del actualizador contra la clave pública Ed25519 configurada.
- **Entradas y binarios endurecidos:** listas estrictas de dominios HTTPS, límite de profundidad en carpetas de Gofile, límite de 32 MiB por frame en Ugoira, bloqueo de ejecutables en `open_file`, validación `https://` en enlaces externos y verificación SHA-256 de `yt-dlp.exe` antes de instalarlo.

---

## 🤝 Contribuir (incluidas nuevas traducciones)

Las contribuciones, reportes de errores, ideas de interfaz y mejoras de documentación son bienvenidas.

1. Abre un issue para comentar cambios grandes, o haz fork del repositorio y crea una rama enfocada.
2. Mantén los cambios coherentes con la estructura y el estilo existentes (backend Rust 2021 + Tauri v2, frontend HTML/CSS/JS vanilla, CSP estricta, sin dependencias de runtime externas).
3. Ejecuta las comprobaciones antes de abrir un pull request:

```powershell
cd src-tauri
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

```powershell
node --check ui/i18n.js
node --check ui/app.js
```

### Añadir o mejorar traducciones

- Todos los diccionarios de la interfaz viven en **`ui/locales/*.json`** (`es.json`, `en.json`). Mantén **paridad 100 % de claves** entre todos los archivos de idioma; una clave ausente o sobrante rompe el contrato de la interfaz.
- Usa `ui/locales/en.json` como estructura de referencia y conserva los marcadores como `{count}`, `{version}`, `{error}` y las claves de atributos para `data-i18n`, `data-i18n-placeholder`, `data-i18n-title` y `data-i18n-aria`.
- Para añadir un idioma nuevo, crea `ui/locales/<code>.json`, registra el código en `SUPPORTED_LANGUAGES` y la resolución de idioma en `src-tauri/src/main.rs`, expónlo en `ui/i18n.js` y en el selector de idioma, y mantén funcionando los respaldos a español/inglés.
- El i18n debe seguir sin dependencias y usar solo `textContent` / `setAttribute` — nunca `innerHTML` — para conservar la CSP estricta.

Reporta las vulnerabilidades de seguridad en privado a través de [SECURITY.md](SECURITY.md), nunca en issues públicos.

---

## ☕ Apoyo Voluntario (Ko-fi)

MediaGlass es **100 % gratuito, código abierto y sin anuncios**. No hay nagware, muros de pago ni funciones bloqueadas por donar.

Si disfrutas de la aplicación y quieres apoyar su desarrollo, puedes invitarme a un café en Ko-fi — de forma totalmente voluntaria:

[![Apoyar en Ko-fi](https://img.shields.io/badge/Ko--fi-Apoyar%20el%20proyecto-FF5E5B?style=flat-square&logo=kofi&logoColor=white)](https://ko-fi.com/MediaGlassDownloaderMGD)

El enlace discreto de apoyo aparece **solo dentro de Acerca de**, nunca como ventana emergente, banner o interrupción. ¡Gracias por usar MediaGlass!

---

## 📄 Licencia

MediaGlass es software libre bajo la **GNU General Public License v3.0 o posterior (GPL-3.0-or-later)**. Puedes usar, estudiar, compartir y modificar el software libremente; si lo distribuyes, debes mantener la misma licencia y poner el código fuente a disposición de los usuarios.

Consulta [LICENSE](LICENSE) o <https://www.gnu.org/licenses/gpl-3.0.html> para ver el texto completo.

---

## 🧱 Estructura del proyecto

```text
ui/                                  Interfaz: index.html, styles.css, app.js, i18n.js
ui/locales/                          es.json, en.json — paridad 100 % de claves
docs/screenshots/                    Capturas de documentación de Liquid Glass Pro
src-tauri/src/main.rs                Estado global, comandos Tauri, bandeja, instancia única, updater
src-tauri/src/models.rs              Tareas, estados, configuración y eventos
src-tauri/src/core/                  Persistencia de cola, descargador, capturador, portapapeles, secretos
src-tauri/src/providers/             Proveedores: pixiv, x, ytdlp, hosters, direct
scripts/verify-updater-signature.mjs Verificación Ed25519/manifiesto/SHA usada por la CI
src-tauri/tauri.conf.json            Ventana, CSP, bundle y configuración del actualizador
.github/workflows/build-windows.yml  CI: fmt, clippy, pruebas, portable + NSIS y Release firmada
SECURITY.md / LICENSE                Política de seguridad y licencia GPL-3.0
README.md / README.es.md             Documentación en inglés y español
```

---

## 🛠️ Desarrollo (compilar desde el código fuente)

Esta sección es solo para desarrolladores. Para uso normal, descarga el instalador o el portable desde [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

**Requisitos:** Windows 10/11 con WebView2, Rust estable (MSVC) y Tauri CLI v2 para empaquetar.

```powershell
cd src-tauri
cargo tauri dev
```

### Compilación release

```powershell
cd src-tauri

# Ejecutable portable (recursos web embebidos mediante custom-protocol)
cargo build --release --locked --features tauri/custom-protocol
# Resultado: target/release/media-glass.exe

# Instalador NSIS + artefactos del actualizador firmados
cargo tauri build --bundles nsis
# Resultado: target/release/bundle/nsis/MediaGlass_<versión>_x64-setup.exe
```

El workflow **Build Windows** de GitHub Actions ejecuta formato, Clippy y pruebas, compila el ejecutable portable y el instalador NSIS, prepara `latest.json` y `SHA256SUMS.txt`, verifica la firma del actualizador contra `plugins.updater.pubkey` y los checksums de los artefactos, y publica una GitHub Release para tags que coincidan con `v*`.

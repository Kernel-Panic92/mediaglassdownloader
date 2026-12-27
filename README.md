# MediaGlass v1.1.1

Descargador de escritorio ultraliviano para Windows con diseño por paneles **Liquid Glass**, tema claro/oscuro sincronizado con Windows y descargas pausables/reanudables. Construido con **Rust (edition 2021) + Tauri v2** y una interfaz **HTML/CSS/JS Vanilla**.

## Instalación (Usuarios)

**No necesitas instalar Rust, Node.js ni ningún paquete adicional.** MediaGlass se distribuye como aplicación lista para usar:

1. Descarga el instalador **`MediaGlass_1.1.1_x64-setup.exe`** o el ejecutable portable **`MediaGlass-portable.exe`** desde **[GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest)**.
2. Ejecuta el archivo descargado:
   - El **instalador** instala MediaGlass y crea los accesos directos.
   - El **portable** se ejecuta directamente sin instalación.
3. Empieza a descargar. Windows 10/11 ya incluye **WebView2** o el instalador lo gestiona automáticamente, y **`yt-dlp` se descarga bajo demanda** desde la propia aplicación cuando se necesita (no hay que instalarlo por separado).

> Rust y Tauri CLI son solo para desarrolladores que quieran compilar el proyecto desde el código fuente. Consulta la sección [Desarrollo (Compilar desde código fuente)](#desarrollo-compilar-desde-código-fuente) al final.

## Funciones

### Plataformas compatibles

- **Pixiv**: obras individuales, álbumes multipágina (`/artworks/ID`), perfiles completos (`/users/ID`) y animaciones **Ugoira** convertidas nativamente a GIF animado. Inicio de sesión integrado con OAuth 2.0 + PKCE o `refresh_token` manual.
- **X / Twitter**: publicaciones individuales (`/status/ID`) y perfiles completos con sesión iniciada (cookies `auth_token`/`ct0` manuales o importadas desde `cookies.txt`). Paginación segura con detección de cursores repetidos, corte si una página no aporta medios nuevos, límite de 50 páginas, timeout estricto de 20 s, mensajes claros para HTTP 401/403/404/429 y progreso en vivo en el registro.
- **yt-dlp multi-sitio**: YouTube (videos, Shorts y listas), TikTok, Instagram, Reddit, Twitch, Facebook, Vimeo, SoundCloud, Bandcamp, Bilibili, Kick, Pinterest y respaldo genérico para cualquier otro sitio soportado por `yt-dlp`. Selector de cookies de YouTube (Ninguno, Firefox, Edge, Chrome, Brave), calidad configurable (mejor, 1080p, 720p, solo audio), nombres de archivo seguros y errores amigables (contenido solo de imágenes en Instagram, contenido que requiere sesión, fallback si las cookies del navegador están bloqueadas).
- **File Hosters**: MediaFire, Pixeldrain (archivos individuales y listas/álbumes), Gofile (carpetas con token de invitado), Google Drive y Dropbox (`dl=1` forzado). Cada plataforma crea su propia subcarpeta cuando `organize_by_platform` está activo y funciona también desde el Capturador.
- **Descargas directas HTTP/HTTPS**: cualquier archivo directo con el motor reanudable.

### Capturador de enlaces

- Monitor de portapapeles opcional que captura enlaces compatibles y los envía al **Capturador de enlaces** en lugar de descargarlos directamente, con notificación nativa.
- Paquetes persistentes en `linkgrabber.json` con expansión/colapso, edición de título, carpeta de destino y calidad, eliminación de archivos individuales o del paquete completo, inicio de un paquete o de todos, y limpieza total.
- Modal **Nueva descarga** con detección de plataforma en tiempo real, carga masiva de enlaces o archivo `.txt`, botón **Agregar a cola** y **Enviar al Capturador**. La resolución ocurre en segundo plano: el modal se cierra de inmediato mostrando `Resolviendo enlace en segundo plano...`.

### Gestión de Descargas

- **Selección múltiple**: casillas por lote (con estado indeterminado), por tarea individual y **Seleccionar todo** limitado a los ítems visibles por el filtro y la búsqueda actuales.
- **Barra flotante de acciones en lote**: pausar seleccionados, reanudar/reintentar seleccionados, cancelar seleccionados, eliminar seleccionados y limpiar selección.
- **Eliminación segura con confirmación**: modal de confirmación Liquid Glass para eliminar seleccionados, quitar un lote o eliminar una tarea individual, con opción opcional y desmarcada por defecto **Eliminar también los archivos descargados del disco** (archivo final, temporal `.part` y GIF final de Ugoira; solo archivos regulares, sin fallar si ya no existen).
- **Filtros persistentes** (`Todas`, `En curso`, `Completadas`, `Fallidas`): se recuerda el último filtro en `localStorage` tras cerrar y reabrir la aplicación.
- **Buscador en tiempo real** por título, archivo, lote o plataforma, insensible a mayúsculas y acentos, con botón rápido `×` y sin mutar la cola.
- **Limpiar completadas** disponible únicamente dentro del panel Descargas.
- **Controles globales compactos en la barra de estado inferior**: Pausar/Reanudar, Reintentar fallidas y Detener, junto al estado del motor, velocidad, ETA y progreso global.

### Motor, interfaz y escritorio

- **Descargas reanudables**: streaming a `.part` + `HTTP Range` (206/200/416), pausa entre bloques con `tokio::sync::watch`, reintentos con backoff exponencial (2 s, 4 s, 8 s) y renombrado atómico al finalizar. Descargas concurrentes configurables (1–4) y límite de velocidad opcional.
- **Cola persistente**: `queue.json` en `%APPDATA%\com.mediaglass.downloader\`; las tareas pendientes o interrumpidas se recuperan al iniciar.
- **Dashboard**: tarjetas KPI de progreso global, velocidad/ETA, total descargado y plataformas, gráfica de velocidad, progreso global y actividad reciente.
- **Ventana e instancia única**: recuerda el último tamaño lógico (`window_width`, `window_height`, mínimos seguros 900×600) y el estado maximizado (`window_maximized`), restaurándolos antes de mostrar la ventana. Si MediaGlass ya está abierto en la bandeja, abrir de nuevo el ejecutable restaura y enfoca la ventana existente sin crear otra instancia ni otro ícono. Minimizar a la bandeja es opcional.
- **Bandeja del sistema limpia**: al salir desde el menú de la bandeja o desde **Acerca de → Salir de MediaGlass**, se elimina explícitamente el ícono de la bandeja antes de cerrar la aplicación para evitar íconos fantasma en Windows.
- **Liquid Glass Pro (v0.9.0)**: rediseño visual con paleta neutra (grafito profundo en oscuro y alabastro cálido en claro), un solo acento azul sistema (`#007AFF` / `#0A84FF`), tipografía nativa del sistema con cifras tabulares, superficies translúcidas con bordes *hairline*, sidebar minimalista de 216 px con **Omnibar** superior para pegar un enlace y pulsar Enter (destino Capturador o Descargas), listas planas sin cajas anidadas en Descargas y Capturador, acciones fantasma con tooltips, badges de plataforma con punto de color, barras de progreso de 3 px, píldora flotante de selección múltiple, toasts discretos y gráfica de velocidad estilo Monitor de Actividad. Mica en Windows 11 con Acrylic de respaldo en Windows 10, modo oscuro automático con `prefers-color-scheme`, notificaciones nativas y bandeja del sistema.
- **Actualizaciones en vivo verificadas (v1.0.0)**: al iniciar se consulta GitHub como máximo una vez cada 12 horas si `auto_check_updates` está activo (interruptor **Buscar actualizaciones automáticamente al iniciar** en Configuración). Si hay una versión SemVer más nueva muestra el badge **Nueva** en Acerca de y un aviso discreto con **Ver actualización**, **Más tarde** (la versión descartada se guarda en `localStorage`) y, en instalaciones NSIS, **Actualizar ahora**. Las actualizaciones en vivo usan `tauri-plugin-updater` contra `latest.json` de GitHub Releases con firma minisign verificada criptográficamente, muestran progreso de descarga/verificación/instalación en tiempo real y se reinician al finalizar. La versión **portable** no instala automáticamente y conserva el enlace a la Release oficial. Si la app está en la bandeja también envía una notificación nativa de Windows. La URL de la Release se valida estrictamente contra `https://github.com/Kernel-Panic92/mediaglassdownloader/releases/`.
- **Multi-idioma ES/EN (v1.1.0)**: interfaz traducida al español e inglés con detección automática del idioma del sistema (`auto`, `es`, `en`), cambio de idioma en vivo desde **Configuración → Apariencia e Idioma** con persistencia inmediata, menú de la bandeja del sistema traducido y diccionarios locales con paridad 100 % de claves. Sin dependencias externas y compatible con la CSP estricta.
- **Updater firmado y verificado en CI (v1.1.1)**: se corrigió un error tipográfico de un carácter en `plugins.updater.pubkey` que impedía verificar las firmas Ed25519; el workflow ahora valida la firma del instalador y de `latest.json` contra la pubkey configurada antes de publicar artefactos.
- **Apoyo voluntario discreto (v1.1.0)**: enlace **Apoyar el proyecto (Ko-fi)** únicamente dentro del panel **Acerca de**. La URL oficial fija `https://ko-fi.com/MediaGlassDownloaderMGD` se valida en el backend mediante el comando `open_kofi_page`; no hay anuncios, nagware ni donaciones en el resto de la interfaz.
- **Panel Acerca de**: versión, actualizaciones, repositorio, diagnóstico seguro, licencia, apoyo voluntario y cierre de la aplicación.
- **Licencia GPL v3.0**: software libre bajo **GNU General Public License v3.0 o posterior (GPL-3.0-or-later)**.
- **Privacidad de credenciales**: tokens y cookies solo se usan en el backend. `pixiv_refresh_token`, `x_auth_token` y `x_ct0` se guardan en el **Administrador de Credenciales de Windows** (servicio `com.mediaglass.downloader`) y nunca se escriben en `config.json` ni se envían al frontend o al registro. La información de diagnóstico redacta secretos.

## Estructura

```text
ui/                                  Interfaz (index.html, styles.css, app.js, i18n.js)
ui/locales/es.json, en.json          Diccionarios i18n (paridad 100 % de claves)
scripts/verify-updater-signature.mjs Verificación Ed25519 de la firma y latest.json en CI
src-tauri/src/main.rs                Estado global, comandos Tauri, bandeja e instancia única
src-tauri/src/models.rs              Tareas, estados, configuración y eventos
src-tauri/src/core/queue.rs          Persistencia y operaciones de cola (incl. borrado seguro)
src-tauri/src/core/downloader.rs     Motor de descargas, reintentos y eventos
src-tauri/src/core/linkgrabber.rs    Capturador de enlaces persistente
src-tauri/src/core/clipboard.rs      Monitor de portapapeles y deduplicación
src-tauri/src/core/secrets.rs        Almacén seguro (Windows Credential Manager) y store en memoria para pruebas
src-tauri/src/providers/             Trait PlatformProvider, registro y proveedores:
  pixiv.rs, x.rs, ytdlp.rs, hosters.rs, direct.rs
.github/workflows/build-windows.yml  CI: pruebas, .exe portable + instalador NSIS y Release
```

## Configuración local

- `config.json`: carpeta de destino, preferencias del motor, cookies de YouTube, ajustes de actualizaciones, idioma de la interfaz (`language`: `auto` | `es` | `en`) y tamaño/estado de la ventana. **Nunca contiene credenciales.**
- `queue.json`: cola de descargas y progreso.
- `linkgrabber.json`: paquetes pendientes del Capturador.
- **Administrador de Credenciales de Windows**: guarda `pixiv_refresh_token`, `x_auth_token` y `x_ct0` bajo el servicio `com.mediaglass.downloader` mediante el crate `keyring`.

Si un `config.json` antiguo contiene credenciales en texto plano, al cargarse se migran automáticamente al Administrador de Credenciales de Windows y el archivo se reescribe sin esos campos. Las credenciales no se muestran en la interfaz después de guardarlas y pueden eliminarse desde **Cuentas** o **Configuración**. Si el Credential Manager devuelve un error del sistema, MediaGlass lo notifica con un mensaje claro y no guarda secretos en texto plano como respaldo.

## Seguridad

- **CSP estricta** en Tauri v2: `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'`.
- **Integridad de yt-dlp.exe**: antes de instalarlo se descarga `SHA2-256SUMS` del release oficial, se verifica su SHA-256 con `sha2` y se elimina el temporal si no coincide. Las consultas de metadatos pasan `--` antes de la URL y la búsqueda de `yt-dlp.exe` ignora entradas relativas del `PATH`.
- **Hosters**: MediaFire solo acepta enlaces directos HTTPS de `mediafire.com`; Gofile solo adjunta su cookie a enlaces HTTPS de `gofile.io` y limita la profundidad de carpetas a 16 niveles.
- **Archivos y enlaces**: `open_external_link` solo acepta URLs `https://`; `open_file` valida archivos regulares con `symlink_metadata` y bloquea extensiones ejecutables (`.exe`, `.msi`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.scr`, `.com`, `.pif`, `.lnk`), abriendo la carpeta contenedora en su lugar. Las ventanas de login solo navegan por HTTPS a dominios de autenticación legítimos (`pixiv.net`, `x.com`, `twitter.com`, `accounts.google.com`, `appleid.apple.com`).
- **ZIP / Ugoira**: cada frame se lee con un límite de 32 MiB para mitigar ZIP bombs; los errores de red omiten la URL para no filtrar tokens. La dependencia `zip` se actualizó a 9.x (9.0.5 o superior, resuelto en 9.10.1) para cerrar las alertas de Dependabot (GHSA-8hxf-qr8p-62x4, GHSA-q7v9-x93c-xqv3, GHSA-m665-v7pm-7grj), manteniendo el límite de 32 MiB por frame y la lectura en memoria.
- **Credenciales**: `pixiv_refresh_token`, `x_auth_token` y `x_ct0` se guardan en el Administrador de Credenciales de Windows mediante `keyring`; `AppConfig` usa `skip_serializing` para esos campos, nunca se escriben en `config.json` y las credenciales legadas en claro se migran y eliminan automáticamente.

## Seguridad y reporte de vulnerabilidades

Consulta [SECURITY.md](SECURITY.md) para la política de seguridad, versiones soportadas y el canal privado de reporte mediante **GitHub Security Advisories** (sin abrir Issues públicos).

## Privacidad

MediaGlass **no recolecta telemetría ni envía datos personales a servidores de terceros**. Las credenciales de Pixiv y X se guardan en el Administrador de Credenciales de Windows; el resto de la configuración y las cookies de YouTube se guardan en `config.json` dentro de tu perfil de usuario, y la cola y el Capturador en `queue.json` y `linkgrabber.json` locales. El monitor de portapapeles es opcional y funciona en local. Las descargas se conectan directamente a las plataformas que elijas.

La comprobación de actualizaciones solo consulta la API pública de GitHub Releases para leer la última etiqueta de versión y su URL; no envía credenciales ni identificadores personales y puede desactivarse en Configuración.

## Firma de código y verificación

Free code signing provided by SignPath.io, certificate by SignPath Foundation.

Microsoft Defender SmartScreen puede mostrar temporalmente un aviso al ejecutar el instalador o el portable (`Windows protected your PC`) mientras se consolida la reputación de la firma. Antes de continuar, confirma que descargaste el archivo desde la página oficial de [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest). Si aparece el aviso, puedes revisar los detalles y elegir ejecutarlo igualmente solo después de verificar su integridad.

Cada Release publica un archivo `SHA256SUMS.txt` con los hashes SHA-256 de los artefactos. Para verificar tu descarga:

1. Descarga `SHA256SUMS.txt` desde la misma Release que el instalador o el portable.
2. Calcula el hash del archivo en PowerShell:
   ```powershell
   Get-FileHash .\MediaGlass_1.1.1_x64-setup.exe -Algorithm SHA256
   # o también: certutil -hashfile .\MediaGlass_1.1.1_x64-setup.exe SHA256
   ```
3. Compara el resultado con la línea correspondiente en `SHA256SUMS.txt`; deben coincidir exactamente (sin distinguir mayúsculas/minúsculas). Si no coincide, no ejecutes el archivo y vuelve a descargarlo desde la Release oficial.

## Licencia

MediaGlass se distribuye bajo la **GNU General Public License v3.0 o posterior (GPL-3.0-or-later)**. Puedes usar, estudiar, compartir y modificar el software libremente; si lo redistribuyes, debes hacerlo bajo la misma licencia y poner el código fuente a disposición de los usuarios.

Consulta el texto completo en [LICENSE](LICENSE) o en https://www.gnu.org/licenses/gpl-3.0.html.

## Desarrollo (Compilar desde código fuente)

Esta sección es **solo para desarrolladores**. Si solo quieres usar MediaGlass, descarga el instalador o el portable desde [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest); no necesitas Rust, Tauri CLI ni Node.js.

Requisitos para compilar: Windows 10/11 con WebView2, Rust estable (MSVC) y, para el instalador, Tauri CLI v2.

```powershell
cd src-tauri
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo tauri dev
```

### Compilación release

```powershell
cd src-tauri

# Ejecutable portable (recursos web embebidos mediante custom-protocol)
cargo build --release --locked --features tauri/custom-protocol
# Resultado: target/release/media-glass.exe

# Instalador NSIS
cargo tauri build --bundles nsis
# Resultado: target/release/bundle/nsis/MediaGlass_<versión>_x64-setup.exe
```

En GitHub, el workflow **Build Windows** ejecuta formato, clippy, pruebas y compila los artefactos `MediaGlass-portable.exe` y el instalador NSIS. Se ejecuta manualmente (`workflow_dispatch`), en cada push a `main` y en tags `v*` (en cuyo caso también crea una Release de GitHub con los binarios adjuntos).

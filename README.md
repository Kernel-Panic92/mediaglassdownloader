# MediaGlass v0.7.2

Descargador de escritorio ultraliviano para Windows con diseño por paneles **Liquid Glass**, tema claro/oscuro sincronizado con Windows y descargas pausables/reanudables. Construido con **Rust (edition 2021) + Tauri v2** y una interfaz **HTML/CSS/JS Vanilla**.

## Instalación (Usuarios)

**No necesitas instalar Rust, Node.js ni ningún paquete adicional.** MediaGlass se distribuye como aplicación lista para usar:

1. Descarga el instalador **`MediaGlass_0.7.2_x64-setup.exe`** o el ejecutable portable **`MediaGlass-portable.exe`** desde **[GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest)**.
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
- **Diseño por paneles Liquid Glass**: superficies `backdrop-filter: blur(28px) saturate(180%)`, Mica en Windows 11 con Acrylic de respaldo en Windows 10, modo oscuro automático con `prefers-color-scheme`, notificaciones nativas y bandeja del sistema.
- **Panel Acerca de**: versión, actualizaciones, repositorio, diagnóstico seguro, licencia y cierre de la aplicación.
- **Licencia GPL v3.0**: software libre bajo **GNU General Public License v3.0 o posterior (GPL-3.0-or-later)**.
- **Privacidad de credenciales**: tokens y cookies solo se usan en el backend, se guardan en `config.json` local y nunca se envían al frontend ni se escriben en el registro. La información de diagnóstico redacta secretos.

## Estructura

```text
ui/                                  Interfaz (index.html, styles.css, app.js)
src-tauri/src/main.rs                Estado global, comandos Tauri, bandeja e instancia única
src-tauri/src/models.rs              Tareas, estados, configuración y eventos
src-tauri/src/core/queue.rs          Persistencia y operaciones de cola (incl. borrado seguro)
src-tauri/src/core/downloader.rs     Motor de descargas, reintentos y eventos
src-tauri/src/core/linkgrabber.rs    Capturador de enlaces persistente
src-tauri/src/core/clipboard.rs      Monitor de portapapeles y deduplicación
src-tauri/src/providers/             Trait PlatformProvider, registro y proveedores:
  pixiv.rs, x.rs, ytdlp.rs, hosters.rs, direct.rs
.github/workflows/build-windows.yml  CI: pruebas, .exe portable + instalador NSIS y Release
```

## Configuración local

- `config.json`: carpeta de destino, preferencias del motor, sesión de Pixiv/X, cookies de YouTube y tamaño/estado de la ventana.
- `queue.json`: cola de descargas y progreso.
- `linkgrabber.json`: paquetes pendientes del Capturador.

Los secretos se guardan en texto plano dentro del perfil de usuario de Windows; no se muestran en la interfaz después de guardarlos y pueden eliminarse desde **Cuentas** o **Configuración**.

## Seguridad

- **CSP estricta** en Tauri v2: `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'`.
- **Integridad de yt-dlp.exe**: antes de instalarlo se descarga `SHA2-256SUMS` del release oficial, se verifica su SHA-256 con `sha2` y se elimina el temporal si no coincide. Las consultas de metadatos pasan `--` antes de la URL y la búsqueda de `yt-dlp.exe` ignora entradas relativas del `PATH`.
- **Hosters**: MediaFire solo acepta enlaces directos HTTPS de `mediafire.com`; Gofile solo adjunta su cookie a enlaces HTTPS de `gofile.io` y limita la profundidad de carpetas a 16 niveles.
- **Archivos y enlaces**: `open_external_link` solo acepta URLs `https://`; `open_file` valida archivos regulares con `symlink_metadata` y bloquea extensiones ejecutables (`.exe`, `.msi`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.scr`, `.com`, `.pif`, `.lnk`), abriendo la carpeta contenedora en su lugar. Las ventanas de login solo navegan por HTTPS a dominios de autenticación legítimos (`pixiv.net`, `x.com`, `twitter.com`, `accounts.google.com`, `appleid.apple.com`).
- **ZIP / Ugoira**: cada frame se lee con un límite de 32 MiB para mitigar ZIP bombs; los errores de red omiten la URL para no filtrar tokens. La dependencia `zip` se mantiene en 2.6.1 (rama 2.x) con esta mitigación como control compensatorio.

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

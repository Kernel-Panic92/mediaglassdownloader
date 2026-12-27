# Política de seguridad de MediaGlass

MediaGlass es un descargador de escritorio para Windows distribuido como software libre bajo la licencia **GNU GPL v3.0 o posterior**. Esta política explica cómo reportar vulnerabilidades y resume el modelo de seguridad del proyecto.

## Versiones soportadas

| Versión | Soporte de seguridad |
| --- | --- |
| **1.1.x** (v1.1.0 y parches 1.1.x) | ✅ Soportada |
| 1.0.x (v1.0.0) | ⚠️ Solo actualización recomendada |
| Última release estable publicada | ✅ Soportada |
| Versiones anteriores a 1.0.0 | ❌ Sin soporte (actualiza a la última release) |

Solo se publican parches de seguridad para la rama **1.1.x** y la última release estable. Las versiones antiguas no reciben correcciones retroactivas.

## Reportar una vulnerabilidad

**No abras Issues públicos para vulnerabilidades de seguridad.** Utiliza el canal privado de **GitHub Security Advisories**:

1. Entra en https://github.com/Kernel-Panic92/mediaglassdownloader/security/advisories/new
2. Describe el problema con el mayor detalle posible: versión afectada, pasos de reproducción, impacto potencial y, si es posible, una prueba de concepto mínima.
3. No publiques detalles explotables hasta que exista una mitigación o corrección coordinada.

También puedes revisar las alertas y avisos publicados en https://github.com/Kernel-Panic92/mediaglassdownloader/security/advisories

### Tiempos objetivo de respuesta

- **Acuse de recibo:** ≤ **72 horas** desde el reporte privado.
- **Evaluación y clasificación inicial:** ≤ 7 días.
- **Mitigación o parche:** se prioriza según gravedad; los problemas críticos o de alta severidad se abordan con prioridad sobre las mejoras de características.
- **Divulgación coordinada:** se acuerda con quien reporta antes de publicar detalles; por defecto se busca un plazo máximo orientativo de 90 días desde el reporte.

Si el reporte queda fuera del alcance de MediaGlass (por ejemplo, una vulnerabilidad de una biblioteca de terceros sin impacto explotable en la aplicación), se indicará el motivo y, cuando proceda, se trasladará al proyecto correspondiente.

## Modelo de seguridad (resumen)

- **Cero telemetría:** MediaGlass no recolecta ni envía telemetría, analítica ni datos personales a servidores de terceros. Las descargas se conectan directamente a las plataformas compatibles elegidas por el usuario. La comprobación de actualizaciones solo consulta fuentes públicas de GitHub.
- **Credenciales locales protegidas:** los tokens y cookies de Pixiv y X (`pixiv_refresh_token`, `x_auth_token`, `x_ct0`) se guardan exclusivamente en el **Administrador de Credenciales de Windows** bajo el servicio `com.mediaglass.downloader` mediante el crate `keyring`. `config.json` nunca escribe credenciales en texto plano; las credenciales legadas en claro se migran y eliminan automáticamente al cargar. Si el Credential Manager falla, la aplicación devuelve un error claro y no cae a un respaldo en texto plano.
- **CSP estricta en Tauri v2:** la interfaz local usa `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'`, sin scripts inline, sin `innerHTML` y sin manejadores de eventos inline. No se cargan fuentes ni recursos externos.
- **Integridad de `yt-dlp.exe`:** antes de instalar el binario descargado se obtiene `SHA2-256SUMS` del release oficial de yt-dlp, se calcula su SHA-256 con `sha2` y se rechaza y elimina el temporal si no coincide. Las consultas de metadatos pasan `--` antes de la URL y la búsqueda de ejecutables ignora rutas relativas del `PATH`.
- **Endurecimiento de entrada y archivos:** validación estricta de dominios HTTPS en File Hosters (MediaFire, Gofile), límite de profundidad en carpetas de Gofile, límite de 32 MiB por frame al convertir Ugoira (mitigación de ZIP bombs), bloqueo de extensiones ejecutables en `open_file`, validación `https://` en enlaces externos y navegación de las ventanas de login restringida a dominios legítimos de autenticación.
- **Actualizaciones en vivo firmadas criptográficamente:** las actualizaciones usan `tauri-plugin-updater` contra el manifiesto `latest.json` publicado en GitHub Releases. Cada instalador incluye una firma minisign verificada con la clave pública embebida en la aplicación antes de instalar; si la firma no es válida, la actualización no se instala. La versión **portable** no ejecuta el actualizador automático y ofrece el enlace a la Release oficial como alternativa segura.
- **Integridad de las releases:** cada Release publica `SHA256SUMS.txt` con los hashes SHA-256 de los artefactos y el workflow de CI verifica los checksums antes de publicar.
- **Firma de código de binarios:** la firma de los ejecutables de Windows cuenta con soporte de **SignPath Foundation** (*Free code signing provided by SignPath.io, certificate by SignPath Foundation*), lo que contribuye a reducir avisos de SmartScreen y permite verificar la procedencia del binario.
- **Cadena de suministro y CI/CD:** las acciones de GitHub están fijadas a commits SHA completos, los permisos del workflow son mínimos (`contents: read` para compilar; `contents: write` solo en el job de publicación de tags) y las release se construyen en GitHub Actions a partir del código fuente etiquetado.

## Buenas prácticas para usuarios

- Descarga MediaGlass únicamente desde https://github.com/Kernel-Panic92/mediaglassdownloader/releases
- Verifica el archivo `SHA256SUMS.txt` de cada Release antes de ejecutar el instalador o el portable.
- Mantén actualizada la aplicación para recibir parches de seguridad.

Gracias por ayudar a mantener MediaGlass y a sus usuarios a salvo.

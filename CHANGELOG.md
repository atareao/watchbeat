# Changelog

## [0.17.2] - 2026-12-15

### Performance

- **Dashboard uptime batch query (#98, #99)**: `batch_calculate_uptime` pasa de 2 queries por
  monitor (7d y 30d) a 2 consultas agregadas `GROUP BY monitor_id` filtradas por
  `monitor_id IN (...)` por carga de `/api/monitors`. Elimina el N+1 que provocaba varios
  segundos de espera al abrir el dashboard en co1 (232k checks, host bajo carga; slow
  statement ~4.2s por query). Se preserva la semántica (excluye `indeterminate`, `(None,None)`
  sin checks atribuibles).


## [0.17.0] - 2026-11-14

### Features

- **a11y del timeline — follow-ups (#86)**: contraste AA del texto de los `Tag` de estado
  (renderizados con `variant="solid"` para que el fondo sea el hex del estado y el par
  texto/fondo cumpla ≥ 4.5:1 en tema claro y oscuro); **roving tabindex** en el timeline
  (una sola parada de `Tab` por gráfico, con ←/→/Home/End y reposicionamiento al cambiar el
  rango); y `statusStyles.ts` → `statusStyles.tsx` con JSX.

## [0.16.0] - 2026-11-14

Cierre de los follow-ups del **Robust Check Engine (#62)**.

### Features

- **Canario de red configurable (#69)**: el intervalo del canario de `netcheck` se
  ajusta desde settings en lugar de estar fijo a 30 s.
- **`error_kind` en el evento SSE (#70)**: el evento SSE incluye la causa tipada
  (`FailureCause`), de modo que el dashboard ya no necesita re-consultar al recibir un
  `down`.
- **Estado del storm breaker (#71)**: el estado (`closed`/`open`) se expone en
  `GET /api/breaker` y se refleja en el dashboard.
- **Agrupación `latency`/`expiry` en el breaker (#72)**: las ráfagas de degradación y
  expiración se coalescen en una única alerta agregada, con episodios **independientes
  por tipo** (latencia ≠ expiración ≠ caídas) y rearme perezoso.
- **Timeline accesible + test SNI real (#63)**: el timeline de checks se distingue sin
  depender del color (patrón + borde superior) y es navegable por teclado con texto
  accesible por barra; se añade un test determinista que verifica que el checker TLS
  envía el hostname como SNI, sin red externa.

### Performance

- **Dedupe DNS single-flight**: una única resolución en vuelo por host, eliminando
  consultas DNS concurrentes redundantes.

### Bug Fixes

- **JWKS vacío (#67)**: la resolución JWKS de `validate_token` queda acotada y no
  recursa cuando el proveedor devuelve un JWKS vacío.

### CI

- **Auditoría de dependencias**: nuevo workflow `security` que ejecuta `cargo audit`
  (backend) y `npm audit` (frontend) en cada PR.

## [0.15.3] - 2026-11-14

### Bug Fixes

- **TCP/TLS multi-dirección (#57)**: `TcpChecker` y `TlsChecker` resuelven todas
  las A/AAAA y prueban cada dirección con un timeout compartido. Un registro
  obsoleto ya no provoca falsos `down`; si todas fallan, se conserva la primera
  causa y un resumen de intentos (acotado a 1 KiB).
- **Test flaky (#55)**: `closed_loopback_port` usa el puerto 1, fuera del rango
  efímero, eliminando la carrera con otros tests en paralelo.

### Security

- **Dependencias (#59)**: `jsonwebtoken` 12 (rsa 0.10, crypto-bigint 0.7,
  ctutils 0.4.8), `rustls-webpki` 0.103.17, `webpki-roots`/`webpki-root-certs`
  1.0.12 y `vite ^8.3.8`. `cargo audit` deja solo `libsqlite3-sys` 0.37
  (bloqueado por sqlx 0.9.0); `npm audit` = 0. 18 alertas Dependabot cerradas.

### Documentation

- `docs/tcp-tls-multi-address.md`, `docs/testing-connect-refused.md` y
  `docs/security-deps.md`.


## [0.15.2] - 2026-11-14

### Bug Fixes

- **DNS multi-dirección (#52)**: el resolver devuelve todas las A/AAAA
  (deduplicadas, IPv4 primero) y el cliente HTTP hace fallback entre ellas, de
  modo que un registro obsoleto ya no provoca falsos `down` con
  `connect_refused`. `Ipv4AndIpv6` conserva las IPv6 en hosts dual-stack.
- **Sonda ping (#31)**: `PingChecker` captura `stderr` y exit code y clasifica
  permisos (`CAP_NET_RAW`) y binario ausente como `error` accionable, y los
  fallos del target como `down`. El target se pasa tras `--`. Imagen con
  `iputils`/`libcap`/`setcap` + `chmod u-s`; compose con `cap_add: [NET_RAW]`.
- **compose.yml**: entrecomillado `OIDC_REDIRECT_URL` (el `:` del mensaje rompía
  el parseo YAML).

### Documentation

- `docs/dns-multi-address.md` y `docs/ping-checker.md`.


## [0.15.1] - 2026-11-14

### Performance

- **Queries de checks (#33)**: índice cubriente único
  `idx_checks_timeline(monitor_id, checked_at DESC, status, response_time_ms)`.
  Elimina `idx_checks_monitor` e `idx_checks_uptime` (redundantes) y ejecuta
  `ANALYZE` tras las migraciones. Timeline de 300k filas: 477 ms → 201 ms.

### Documentation

- `docs/checks-query-perf.md` y `plans/PLAN-003-ARCHIVED.md`.


## [0.15.0] - 2026-11-14

### Features

- **Robust Check Engine** (PLAN-002, fases 1-5): atribución de fallos y resiliencia de red.
  - Fase 1: resolver DNS propio con caché TTL y fallback multi-upstream (`WATCHBEAT_DNS_UPSTREAMS`).
  - Fase 2: taxonomía de causas (`FailureCause`) persistida en `checks.error_kind`.
  - Fase 3: canario de red (`NetworkHealth`) + estado `indeterminate` (observabilidad, no incidente).
  - Fase 4: jitter de ticks del scheduler (anti *thundering herd*).
  - Fase 5: breaker anti-tormenta (una alerta agregada por episodio) + pestaña "Tormenta".

### Documentation

- `docs/robust-check-engine.md` (visión global) y `docs/adr/` (decisiones clave).
- Docs por fase: DNS, taxonomía, atribución, jitter y breaker.

## [0.11.0] - 2026-08-30

### Documentation

- Rewrite README with comprehensive project documentation
- Add self-hoster deployment guide

### Features

- Add status filter to checks history
- Add status filter to checks history + documentation overhaul

### Miscellaneous Tasks

- Update frontend build artifacts
- Bump version to v0.11.0

### Other

- V0.11.0

### Styling

- Update branding assets and favicons
## [0.9.0] - 2026-08-29

### Bug Fixes

- Añadir token/grace_seconds/last_seen_at a queries SQL y MonitorSummary
- StopPropagation en items del menú ⋮ de MonitorCard
- StopPropagation en check, toggle y delete de MonitorCard
- MonitorCard misma altura para heartbeat, spinner sin desplazar grid, eliminar HeartbeatCard.tsx
- WatchBeat clickeable a dashboard, íconos por tipo, toggle en heartbeats, stopPropagation, editar abre modal
- Eliminar scheduler info del dashboard (no relevante con heartbeats)
- StopPropagation en botones, card click navega a detalle (monitores) o editar (heartbeats)
- Consolidation_loop reads full period data and runs on startup
- Add dominant_status to consolidated buckets response
- Show uptime with 1 decimal instead of Math.round()
- Heartbeat detail view - status from grace period, health chart, binary pulse bars
- Dashboard status counts heartbeats by grace period, not last check status
- Limit consolidated buckets to last 60 per period
- Limit consolidated buckets to last 60 per period (consolidation creates new timestamps each run)
- Prune old consolidated buckets after each insert cycle to prevent unbounded growth

### Features

- Show heartbeats alongside monitors in unified dashboard
- Merge heartbeats in dashboard into development
- Dashboard mejorado — stats unificadas, heartbeat modal inline, ruta heartbeats eliminada
- Stats de latencia, uptime 24h/30d/1a y caducidad certificado en MonitorDetail
- Add consolidated_metrics schema and model
- Add consolidated_metrics CRUD methods
- Add hourly consolidation loop for metrics
- Route 6h+ ranges to consolidated_metrics, keep 1h real-time
- Make retention_days configurable via WATCHBEAT_RETENTION_DAYS
- Change consolidation to 60 buckets and enforce minimum 60s interval

### Miscellaneous Tasks

- Sync vampus version to 0.8.0

### Performance

- Move cleanup_old_checks from scheduler loop to hourly consolidation loop

### Refactor

- Polish heartbeat cards & dashboard integration
- Heartbeat como tipo de monitor en dashboard — grid único, modal único, DashboardItem unificado
- Cards clickables navegan a monitor detail, stopPropagation en botones
- Eliminar tabla heartbeats — heartbeat como tipo de monitor
- MonitorCard unificado sin HeartbeatView, Dashboard sin fetchHeartbeats
- Settings con tabs (General/Notificadores/Status Pages), AppLayout top bar, limpieza rutas
- Settings con tabs de un solo nivel (sin anidamiento)

### Revert

- Remove take(60) limit - consolidated always has exactly 60 buckets

### Styling

- Fmt fixes after consolidation tasks
## [0.8.0] - 2026-08-27

### Features

- Unify dashboard and monitors into single view
- Merge unified dashboard into development

### Miscellaneous Tasks

- Bump version to 0.8.0
- Update Cargo.lock for v0.8.0

### Other

- V0.8.0
## [0.7.2] - 2026-08-27

### Bug Fixes

- Latency notification fallback + default 24h view
- Latency notification fallback + default 24h view
- Default-view-24h
- Pagination-and-fixes

### Features

- Paginación completa + JWKS rotation + Matrix fix + template placeholders
- Paginación completa + JWKS rotation + Matrix fix + template placeholders

### Miscellaneous Tasks

- Bump version to 0.7.2
## [0.7.1] - 2026-08-26

### Other

- Settings auth, monitor config field name, settings tabs (#8)
## [0.5.0] - 2026-08-25

### Other

- V0.5.0
## [0.4.2] - 2026-08-25

### Bug Fixes

- Placeholders SQL en get_timeline_buckets
- Merge sql-placeholders into develop
- Buckets adaptativos basados en rango real de datos
- Strftime con substr para timestamp limpio + span desde Rust
- Bucketing en Rust en lugar de SQL
- Comparación directa de strings ISO 8601 en bucketing
- Usar Link de react-router en lugar de <a href=#/...>
- Scheduler robusto con auto-recuperación y checks paralelos
- Sql-placeholders

### Features

- Merge feature/unify-charts into develop
- 80 bloques fijos con gris para sin datos
- Extraer info TLS en checker HTTP
- Mejorar LoginPage con theme-aware y toggle
- Organizar formulario de monitores en tabs

### Miscellaneous Tasks

- Bump version to 0.4.2
- Bump version to 0.5.0
- Bump version to 0.6.0

### Refactor

- Unificar Health Chart y Latencia en un solo gráfico
- Extraer ThemeProvider a contexto React
## [0.4.1] - 2026-08-25

### Bug Fixes

- Placeholders SQL en get_timeline_buckets

### Features

- Health chart con buckets adaptativos y selector de rango
- Merge feature/timeline-buckets into develop

### Miscellaneous Tasks

- Bump version to 0.4.1

### Other

- V0.4.1
## [0.4.0] - 2026-08-25

### Features

- Monitor detail redesign + name uniqueness + indexes
- Release 0.4.0

### Miscellaneous Tasks

- Bump version to 0.4.0
## [0.3.0] - 2026-08-25

### Features

- Monitor review — monitor_notifiers table, checker tests, config fields

### Miscellaneous Tasks

- Bump version to 0.3.0
## [0.2.1] - 2026-08-25

### Bug Fixes

- Heartbeat ping endpoint returns 401 (auth middleware)
- Heartbeat ping endpoint returns 401 (auth middleware)

### Features

- Notifier review — factory completa, test multi-tipo, 43 tests, vista simplificada

### Miscellaneous Tasks

- Bump version to 0.2.1

### Other

- V0.2.0
## [0.2.0] - 2026-08-25

### Documentation

- Plan v2 features de producción

### Features

- Vigilatrs v0.1 — uptime monitor con Rust+React
- *(fase1)* SSL checker + confirmación caída + body validation
- *(fase2)* Multi-notifier, status pages y heartbeats
- *(frontend-fase2)* Status pages, heartbeats y multi-notifier
- *(fase3)* SSE en vivo, dark mode y gráfica de latencia
- *(fase4)* Export CSV/JSON, backup, retención configurable, compose
- 8 notificadores — Telegram, Matrix, ntfy, Webhook, Slack, Discord, Email, Gotify
- Prometheus metrics, tags, login branding, connectivity check
- Update dependencies — Rust (tokio 1.53, reqwest 0.13, sqlx 0.9, jsonwebtoken 11, base64 0.23) + Frontend (antd 6, vite 8, ts 7)
- Update dependencies — Rust + Frontend

### Miscellaneous Tasks

- Add gitignore + dockerignore, remove tracked build artifacts
- Remove unused migrations dir (inline schema in db.rs)
- Bump version to 0.2.0

### Refactor

- Sqlx + tests (49 tests, 0 warnings)
- Restore sqlx migrations (migrate! instead of inline schema)

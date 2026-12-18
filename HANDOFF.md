# Handoff — watchbeat — 2026-12-18 (sesión #79)

## Objetivo
Corregir la atribución de red para HTTP 4xx/5xx y exponer la salud de red por check
(visualización de `indeterminate`), y publicar la release v0.18.0.

## Estado
- **Release v0.18.0**: bump minor (feat: campo `network_health` + UI; fix: atribución 4xx/5xx).
  - Deploy: gitflow feature → development → release/0.18.0 → main + tag `v0.18.0`.
  - Imagen `ghcr.io/atareao/watchbeat:latest` construida por GitHub Actions al mergear a `main`.
  - co1: `docker compose pull && up -d` en `/home/lorenzo/docker/dockge/stacks/watchbeat`.

## Cambio implementado (backend)
- `attribution.rs`: `classify`/`attribute` aceptan `status_code`. HTTP **4xx/5xx → `down` SIEMPRE**
  (prueban que se alcanzó el target), con cualquier `NetworkHealth`. Fallos de red pura
  (connect_refused, connect_timeout, network_unreachable, dns_timeout, dns_servfail, tls_error)
  → `indeterminate` cuando la red está `Down`.
- `models.rs`: `CheckResult` gana `network_health: Option<String>` (`skip_serializing_if`).
- `db.rs`: columna `network_health TEXT` en `checks` + **migración idempotente**
  (PRAGMA table_info + ALTER condicional). SELECTs actualizadas. Binds de `insert_check` y
  `record_heartbeat_pulse` coherentes.
- `scheduler.rs` / `routes/monitors.rs`: pasan `outcome.status_code` a `attribute()` y rellenan `network_health`.

## Cambio implementado (frontend)
- `api/http.ts` y `hooks/useSse.ts`: `network_health` tipado.
- `theme/statusStyles.tsx`: helpers `indeterminateTooltip` / `networkHealthLabel`.
- `MonitorCard`, `Dashboard`: tooltip de `indeterminate`.
- `MonitorDetail`: tooltip dinámico según `network_health` + columna "Red" (Tag) + propagación por SSE.

## Diagnóstico del reporte original
El monitor `atareao` (co1) NO registró ningún 502: todos los checks de la ventana investigada
devolvieron `200`. El fix es **preventivo** respecto a ese reporte, pero corrige un gap real
(5xx durante caída de egress local ya no se silencia como `indeterminate`).

## OpenSpec
- Change proposal activo: `openspec/changes/http-5xx-attribution/` (proposal, design, specs attribution+db, tasks).
- **Pendiente**: archivar el change tras validar los headers del delta (cuidado con el bug conocido
  de `openspec archive` + matching exacto de headers).

## Artefactos
- Plan: `plans/PLAN-018.md` (COMPLETADO).
- Auditorías: `rust-reviewer` ✅ APROBADO · `react-reviewer` ✅ APROBADO.
- Tests: `cargo test` verde (~375), `clippy -D warnings` limpio, `tsc --noEmit` + `npm run build` OK.

## Follow-ups
- Verificación visual en navegador de los tooltips/columna "Red" (no hecha en esta sesión).
- Considerar `MonitorSummary` con `network_health` si se quiere enriquecer el tooltip en `MonitorCard`/`Dashboard`.
- Archivar el change de OpenSpec cuando proceda.
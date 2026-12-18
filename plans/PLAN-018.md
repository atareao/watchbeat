# PLAN-018: HTTP 5xx attribution + visualización de `indeterminate`

## Estado: COMPLETADO

## Origen / diagnóstico
Reporte inicial: watchbeat (co1) parecía no detectar un 502 en `atareao.es` desde las 06:02.
Investigación: se volcó la BD de co1 y se revisaron los checks del monitor `atareao`
(`https://atareao.es`, interval=60s, confirmations_required=0, enabled). TODOS los checks de
la ventana investigada (04:00–07:00 UTC) devolvieron `200`. No hubo 502 registrado. El 502
observado fue intermitente (duró <60s), en otra ruta, o client-side — no capturado por el
intervalo de 60s.

Aun así, la investigación destapó un bug real de diseño en la atribución de red:

## Bug raíz (atribución)
`attribution.rs` trataba TODOS los fallos como `indeterminate` cuando `NetworkHealth::Down`
(salvo `DnsNxdomain`). Esto incluía HTTP 4xx/5xx, que PRUEBAN que se alcanzó el target
(recibimos respuesta). El design doc lo anotaba como follow-up pendiente.

## Cambios implementados

### Backend
- [x] `attribution.rs`: `classify(cause, health, status_code)` y `attribute(status, cause, health, status_code)`
      aceptan `status_code`. HTTP 4xx/5xx → `"down"` SIEMPRE. Fallos de red puros → `indeterminate` con red `Down`.
- [x] `scheduler.rs` y `routes/monitors.rs`: pasan `outcome.status_code` a `attribute()`.
- [x] `models.rs`: `CheckResult` gana `network_health: Option<String>` (con `skip_serializing_if`).
- [x] `db.rs`: columna `network_health TEXT` en `checks` + migración idempotente (PRAGMA table_info + ALTER condicional);
      SELECTs actualizadas; binds de `insert_check` y `record_heartbeat_pulse` coherentes.
- [x] Tests: tabla de verdad ampliada (4xx/5xx × cada NetworkHealth, red pura down), migración, serialización.

### Frontend (visualización de `indeterminate`)
- [x] `api/http.ts` y `hooks/useSse.ts`: campo `network_health` tipado (`healthy|dns_degraded|down|unknown`, opcional).
- [x] `theme/statusStyles.tsx`: helpers `indeterminateTooltip(networkHealth?)` y `networkHealthLabel(...)`.
- [x] `MonitorCard.tsx`: `Tooltip` en status `indeterminate`.
- [x] `Dashboard.tsx`: `Tooltip` en la Statistic "Indeterminados".
- [x] `MonitorDetail.tsx`: tooltip dinámico con `network_health`; columna "Red" con `Tag` de Ant Design; SSE propaga `network_health`.

## Criterios de aceptación
- [x] HTTP 502/503/504 (y 4xx) con `NetworkHealth::Down` → `down` (alertables).
- [x] Fallos de red pura con `NetworkHealth::Down` → `indeterminate`.
- [x] `network_health` persistido por check y expuesto en la API (compatibilidad hacia atrás).
- [x] `indeterminate` mantiene su status (no alertable); solo mejora su visualización con tooltip explicativo.
- [x] `cargo test` verde (~375 tests), `cargo clippy -D warnings` limpio, `cargo fmt --check` limpio.
- [x] `npx tsc --noEmit` y `npm run build` OK en frontend.

## Auditoría
- `rust-reviewer`: APROBADO (sin hallazgos críticos/altos).
- `react-reviewer`: APROBADO (sin issues bloqueantes; observaciones de baja severidad por límite de datos agregados en MonitorCard/Dashboard).

## Nota
El fix es preventivo respecto al reporte original (no hubo 502 registrado en el monitor), pero corrige
un gap real: ante errores del servidor durante una caída de egress local, ahora se alerta correctamente
en lugar de silenciarse como `indeterminate`.
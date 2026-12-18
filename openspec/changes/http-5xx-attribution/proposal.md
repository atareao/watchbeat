# Proposal: HTTP 4xx/5xx attribution + network health exposure

**Issue:** [#101](https://github.com/atareao/watchbeat/issues/101)
**Plan:** `plans/PLAN-018.md`

## Why

La atribución de red (change `network-attribution`, archivado 2026-11-13) trataba TODOS los
fallos como `indeterminate` cuando `NetworkHealth::Down`, salvo `DnsNxdomain`. Esto incluía los
errores HTTP 4xx/5xx, que **prueban que el target fue alcanzado** (recibimos una respuesta HTTP).
Consecuencia: un 502/503 del servidor durante una caída del egress local se silenciaba como
`indeterminate` y **no alertaba**. El propio design doc original lo anotaba como follow-up pendiente.

Nota de contexto: el reporte inicial que motivó la investigación (un 502 en `atareao.es` desde co1)
resultó no estar registrado por watchbeat (todos los checks de esa ventana fueron `200`); el fix es
**preventivo** respecto a ese reporte, pero corrige un gap real.

## What Changes

- **`attribution` modificada**: `classify(cause, health, status_code)` y `attribute(status, cause, health, status_code)`
  aceptan el `status_code`. Regla nueva: **HTTP 4xx/5xx → `down` SIEMPRE**, con cualquier `NetworkHealth` (el
  target respondió). Los fallos de red puros (connect_refused, connect_timeout, network_unreachable,
  dns_timeout, dns_servfail, tls_error) siguen dando `indeterminate` cuando la red está `Down`.
- **`db` modificada**: se persiste `network_health` en la columna homónima de `checks` para exponer la
  salud de red en el momento del check (migración idempotente).
- **`models` modificada**: `CheckResult` gana `network_health: Option<String>` (aditivo, compatible).
- **`scheduler` / `routes`**: pasan el `status_code` al clasificador y rellenan `network_health`.
- **Frontend**: visualización del estado `indeterminate` con tooltip explicativo según `network_health`
  (MonitorCard, Dashboard, MonitorDetail) y columna "Red" en el detalle.

## Impact

- **Backend**: `attribution.rs`, `models.rs`, `db.rs`, `scheduler.rs`, `routes/monitors.rs`.
- **Frontend**: `api/http.ts`, `hooks/useSse.ts`, `theme/statusStyles.tsx`, `MonitorCard.tsx`, `Dashboard.tsx`, `MonitorDetail.tsx`.
- **BD**: adición de la columna `network_health TEXT` a `checks` (migración idempotente con PRAGMA table_info + ALTER condicional). Sin datos backfilled: los checks antiguos quedan con `network_health = NULL`.
- **Contrato API**: campo opcional aditivo; consumidores previos no se ven afectados.
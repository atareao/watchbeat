## Preparación
- [x] Issue #37 creado
- [x] Change proposal OpenSpec creado
- [x] Rama `feature/network-attribution`

## RED — Tests
- [x] Canario: sondeos OK + DNS OK → `healthy`
- [x] Canario: sondeos IP OK + DNS falla → `dns_degraded`
- [x] Canario: todos los sondeos IP fallan → `down`
- [x] Canario: estado inicial → `unknown`
- [x] Canario: un sondeo que expira cuenta como fallo
- [x] Canario: lectura del handle no bloqueante y actualizada por ciclo
- [x] Clasificador: tabla de verdad completa (up, nxdomain, healthy, unknown, dns_degraded+dns_*, dns_degraded+no-dns, down)
- [x] Clasificador: `indeterminate` ≠ `down`/`error`
- [x] Scheduler: fallo real + red sana → `down` (notifica)
- [x] Scheduler: fallo DNS + red `dns_degraded` → `indeterminate` (NO notifica, no cambia was_up)
- [x] Scheduler: `run-check` manual usa la misma atribución
- [x] DB: columna `network_health` persistida en `checks` con migración idempotente
- [x] Frontend: tipado y visualización de `indeterminate` en Dashboard/MonitorDetail

## GREEN — Implementación
- [x] `backend/src/netcheck.rs`: `NetworkHealth`, `NetworkHealthHandle`, task del canario.
- [x] `backend/src/attribution.rs`: `classify(cause, health)` con tabla de verdad.
- [x] `backend/src/models.rs`: `CheckResult` con `network_health`.
- [x] `backend/src/db.rs`: migración de esquema para `network_health` en `checks`.
- [x] `backend/src/scheduler.rs` y `backend/src/routes/monitors.rs`: pasan la salud de red al clasificador.
- [x] Frontend: tipado y visualización de `network_health` en `api/http.ts`, `hooks/useSse.ts`, `MonitorCard` y `MonitorDetail`.

## REFACTOR
- [x] `cargo clippy --all-targets --all-features -- -D warnings` limpio
- [x] `npx tsc --noEmit` limpio
- [x] `npm run build` OK

## Documentación
- [x] Crear `docs/network-attribution.md`

## Cierre
- [x] `cargo test` verde
- [x] PR a `development` (`Closes #37`)
- [x] Change proposal OpenSpec creado (activo)
# Design

## Context

Ver `proposal.md` — Why. Tras la Fase 2:
- `FailureCause` clasifica el motivo; `status_for(cause)` da el status base
  (`down`/`error`).
- Pero ese status base no distingue si el fallo es del **target** o de **nuestra
  conectividad de salida**. Los incidentes de producción fueron caídas del DNS
  de salida del host.
- El scheduler (`scheduler.rs`) decide notificación a partir de `is_up`
  (`status == up || warning`): cualquier `down`/`error` alerta.

## Goals / Non-Goals

**Goals**
- Medir la salud de la propia salida sin depender del DNS del sistema.
- Decidir de forma **determinista** a quién se atribuye el fallo.
- Introducir `indeterminate` como estado **no alertable** y distinguible.
- Reflejarlo en notificación, uptime y UI.

**Non-Goals**
- Reintentos (descartados).
- Cambiar las causas (`FailureCause`) ni `status_for` (base, Fase 2).
- Geografía/multi-región; un solo canario local.
- Reconstruir el pasado: sin backfill de checks antiguos.

## Decisions

- **D1 · Canario como task tokio independiente.** `netcheck` corre en su propio
  task con `tokio::time::interval` (default 30 s, `MissedTickBehavior::Skip`),
  separado del scheduler de monitores.
- **D2 · Sondeos sin DNS.** Los sondeos de conectividad son **TCP connect por IP**
  a `1.1.1.1:53`, `8.8.8.8:53`, `9.9.9.9:53` (nunca por nombre), para no depender
  del DNS del sistema. Añade **una** resolución DNS de un nombre conocido
  (`cloudflare.com`) vía el resolver propio de la Fase 1 para medir el camino DNS.
- **D3 · Derivación de `NetworkHealth`.**
  - Todos los TCP fallan → `down`.
  - Algún TCP OK pero la resolución falla → `dns_degraded`.
  - Todo OK → `healthy`.
  - Antes del primer sondeo → `unknown` (estado inicial; el clasificador lo trata
    como «sin información» y **no** atribuye a la red).
- **D4 · Publicación vía handle compartido.** `NetworkHealthHandle` (clonable,
  `Send+Sync`) con `current() -> NetworkHealth`. Internamente `tokio::sync::watch`
  (lectura no bloqueante del último valor).
- **D5 · Clasificador puro.** `attribution::classify(cause: Option<FailureCause>,
  health: NetworkHealth, status_code: Option<u16>) -> &'static str` sin I/O,
  tabla de verdad explícita (ver `specs/attribution/spec.md`).
  **Nota clave**: Los códigos de estado HTTP 4xx y 5xx prueban que se alcanzó el target
  (recibimos una respuesta HTTP), por lo que siempre se tratan como fallos del
  target (`down`), independientemente de la salud de la red local.
- **D6 · Aplicación en dos puntos.** La atribución se aplica en (a) el path
  programado (`run_monitor_check`) y (b) el `run-check` manual de la ruta, usando
  la salud actual.

## Risks / Trade-offs

- [El canario genera tráfico saliente periódico] → despreciable.
- [Ventana de carrera: el check y el canario no son atómicos] → se usa la última
  salud publicada; el intervalo del canario (30 s) ≫ la duración de un check.
- [Down de red oculta un down real del target] → es el comportamiento
  **deseado**: durante una caída de red del host no se puede atribuir; se marca
  `indeterminate` y no alerta.

## Migration Plan

- Adición de columna `network_health` en `checks` (migración idempotente).
- Despliegue normal. Rollback = revertir el PR (los checks `indeterminate`
  existentes quedarían como un valor no reconocido; inocuo).
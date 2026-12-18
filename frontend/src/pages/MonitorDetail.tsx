import { useEffect, useState, useCallback, useMemo, useRef } from "react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";
import { useParams, useNavigate } from "react-router";
import {
  Card,
  Typography,
  Spin,
  Table,
  Tag,
  Button,
  Descriptions,
  Space,
  Tooltip,
  message,
  Statistic,
  Row,
  Col,
  Modal,
  Form,
  Input,
  InputNumber,
  Select,
  Switch,
  Tabs,
  Segmented,
} from "antd";
import {
  BarChartOutlined,
  HeartOutlined,
  ClockCircleOutlined,
  EditOutlined,
  SettingOutlined,
} from "@ant-design/icons";
import {
  fetchMonitor,
  fetchChecks,
  fetchTimelineBuckets,
  fetchNotifiers,
  fetchSetting,
  updateMonitor,
  type Monitor,
  type CheckResult,
  type TimelineBucket,
} from "../api/http";
import { useSse } from "../hooks/useSse";
import { statusStyle, STATUS_STYLES, networkHealthLabel, indeterminateTooltip } from "../theme/statusStyles";
import dayjs from "dayjs";
import relativeTime from "dayjs/plugin/relativeTime";
import "dayjs/locale/es";

dayjs.extend(relativeTime);
dayjs.locale("es");

const { Title, Text } = Typography;

const STATUS_TAG: Record<string, { color: string; text: string }> = {
  up: { color: "green", text: "UP" },
  warning: { color: "gold", text: "WARNING" },
  down: { color: "red", text: "DOWN" },
  error: { color: "orange", text: "ERROR" },
  // Failure not attributable to the target (e.g. host network/DNS down).
  indeterminate: { color: "purple", text: "INDETERMINATE" },
};

const MONITOR_TYPES = [
  { value: "http", label: "HTTP(S)" },
  { value: "tcp", label: "TCP" },
  { value: "ping", label: "Ping" },
  { value: "tls", label: "TLS/SSL" },
];

interface ConfigField {
  name: string;
  label: string;
  type: "select" | "number" | "boolean" | "text";
  defaultValue?: unknown;
  tooltip?: string;
  options?: { value: string | number; label: string }[];
}

const CONFIG_FIELDS: Record<string, ConfigField[]> = {
  http: [
    {
      name: "method",
      label: "Método HTTP",
      type: "select",
      defaultValue: "GET",
      tooltip:
        "HEAD es el más rápido y eficiente (no descarga el body). GET descarga la página completa. POST envía datos en el body. Para monitorización de uptime, HEAD es la opción recomendada.",
    },
    {
      name: "expected_status",
      label: "Status esperado",
      type: "select",
      defaultValue: 200,
      tooltip:
        "Código HTTP que el servidor debe devolver para considerar el monitor UP. Por defecto se acepta cualquier código 2xx o 3xx, pero puedes exigir uno concreto.",
      options: [
        { value: 200, label: "200 OK" },
        { value: 201, label: "201 Created" },
        { value: 204, label: "204 No Content" },
        { value: 301, label: "301 Moved Permanently" },
        { value: 302, label: "302 Found" },
        { value: 304, label: "304 Not Modified" },
        { value: 400, label: "400 Bad Request" },
        { value: 401, label: "401 Unauthorized" },
        { value: 403, label: "403 Forbidden" },
        { value: 404, label: "404 Not Found" },
        { value: 500, label: "500 Internal Server Error" },
        { value: 502, label: "502 Bad Gateway" },
        { value: 503, label: "503 Service Unavailable" },
      ],
    },
    {
      name: "expected_body",
      label: "Body esperado",
      type: "text",
      tooltip:
        'Texto o patrón regex que debe aparecer en la respuesta del servidor. Si se marca "Body es regex", se interpreta como expresión regular.',
    },
    {
      name: "body_is_regex",
      label: "Body es regex",
      type: "boolean",
      defaultValue: false,
      tooltip:
        'Si está activado, el campo "Body esperado" se interpreta como una expresión regular en lugar de una búsqueda de texto exacta.',
    },
    {
      name: "expiry_days",
      label: "Días para expiry del certificado",
      type: "number",
      defaultValue: 14,
      tooltip:
        "Número de días antes de la expiración del certificado TLS para enviar una notificación de advertencia. Ej: con 14 días recibirás una alerta cuando queden 14 días o menos.",
    },
  ],
  tls: [
    {
      name: "expiry_days",
      label: "Días para expiry",
      type: "number",
      defaultValue: 14,
      tooltip:
        "Número de días antes de la expiración del certificado TLS para enviar una notificación de advertencia.",
    },
  ],
  tcp: [],
  ping: [],
};

// ── Range options with bucket sizes ──
interface RangeOption {
  label: string;
  labelLong: string;
  hours?: number;
  days?: number;
  bucketSeconds: number;
}

const RANGE_OPTIONS: RangeOption[] = [
  { label: "1h", labelLong: "Última hora", hours: 1, bucketSeconds: 60 },
  { label: "6h", labelLong: "Últimas 6 horas", hours: 6, bucketSeconds: 300 },
  {
    label: "12h",
    labelLong: "Últimas 12 horas",
    hours: 12,
    bucketSeconds: 600,
  },
  { label: "24h", labelLong: "Último día", hours: 24, bucketSeconds: 900 },
  { label: "7d", labelLong: "Últimos 7 días", days: 7, bucketSeconds: 7200 },
  {
    label: "15d",
    labelLong: "Últimos 15 días",
    days: 15,
    bucketSeconds: 14400,
  },
  { label: "30d", labelLong: "Último mes", days: 30, bucketSeconds: 28800 },
  { label: "3m", labelLong: "Últimos 3 meses", days: 90, bucketSeconds: 86400 },
  {
    label: "6m",
    labelLong: "Últimos 6 meses",
    days: 180,
    bucketSeconds: 172800,
  },
];

// ── Helper: get health color for a bucket ──
function healthColor(upPct: number, status: string): string {
  // Every non-"up" state takes its colour from the shared token, so `warning`
  // and `error` are treated symmetrically (never a green bar with error hatching).
  if (status === "no_data") return statusStyle("no_data").color;
  // Indeterminate = failure not attributable to the target: violet, never red,
  // so it is not confused with a real "down" bucket.
  if (status === "indeterminate") return statusStyle("indeterminate").color;
  if (status === "warning") return statusStyle("warning").color;
  if (status === "error") return statusStyle("error").color;
  if (status === "down") return statusStyle("down").color;
  // "up" keeps the uptime gradient (colour = uptime band).
  if (upPct >= 99) return "#22c55e";
  if (upPct >= 95) return "#4ade80";
  if (upPct >= 90) return "#86efac";
  if (upPct >= 75) return "#facc15";
  if (upPct >= 50) return "#fb923c";
  return "#ef4444";
}

// ── Helper: does a bucket carry attributable data? ──
// A bucket counts towards uptime/latency averages only when its checks are
// attributable to the target. "indeterminate" buckets (e.g. our own network/DNS
// was down) have up_pct = 0 and no meaningful latency, so they must neither
// penalise the target nor dilute its averages (D8).
function isAttributableBucket(b: TimelineBucket): boolean {
  return b.dominant_status !== "no_data" && b.dominant_status !== "indeterminate";
}

// ── Helper: format bucket time label ──
function formatBucketTime(bucketStart: string, bucketSeconds: number): string {
  const d = dayjs(bucketStart);
  if (bucketSeconds >= 86400) return d.format("DD/MM");
  if (bucketSeconds >= 3600) return d.format("DD/MM HH:mm");
  return d.format("HH:mm");
}

// ── Monitor Stats Card (latency, uptime 24h/30d/1y, cert expiry) ──
function MonitorStats({
  monitor,
  latestCheck,
}: {
  monitor: Monitor;
  latestCheck: CheckResult | null;
}) {
  const isHeartbeat = monitor.type === "heartbeat";
  const [stats, setStats] = useState<{
    latency24h: number | null;
    uptime24h: number | null;
    uptime7d: number | null;
    uptime30d: number | null;
  }>({ latency24h: null, uptime24h: null, uptime7d: null, uptime30d: null });
  const [loading, setLoading] = useState(!isHeartbeat);

  useEffect(() => {
    if (isHeartbeat) return;
    setLoading(true);

    // Fetch 24h, 7d, and 30d buckets in parallel
    Promise.all([
      fetchTimelineBuckets(monitor.id, { hours: 24, bucket_seconds: 900 }),
      fetchTimelineBuckets(monitor.id, { days: 7, bucket_seconds: 10080 }),
      fetchTimelineBuckets(monitor.id, { days: 30, bucket_seconds: 28800 }),
    ])
      .then(([b24h, b7d, b30d]) => {
        const calcUptime = (buckets: TimelineBucket[]) => {
          const withData = buckets.filter(isAttributableBucket);
          if (withData.length === 0) return null;
          return (
            Math.round(
              (withData.reduce((sum, b) => sum + b.up_pct, 0) /
                withData.length) *
                100,
            ) / 100
          );
        };
        const calcLatency = (buckets: TimelineBucket[]) => {
          const withData = buckets.filter(isAttributableBucket);
          if (withData.length === 0) return null;
          return Math.round(
            withData.reduce((sum, b) => sum + b.avg_response_time_ms, 0) /
              withData.length,
          );
        };
        setStats({
          latency24h: calcLatency(b24h.buckets),
          uptime24h: calcUptime(b24h.buckets),
          uptime7d: calcUptime(b7d.buckets),
          uptime30d: calcUptime(b30d.buckets),
        });
      })
      .catch(() => {
        // ignore
      })
      .finally(() => setLoading(false));
  }, [monitor.id, isHeartbeat]);

  const certExpiry = latestCheck?.tls_cert_expires_at ?? null;
  const certDaysLeft = latestCheck?.tls_cert_days_left ?? null;

  // Heartbeat stats
  if (isHeartbeat) {
    const hbStatus = monitor.last_seen_at
      ? (() => {
          const elapsed = Date.now() - new Date(monitor.last_seen_at).getTime();
          return elapsed < (monitor.grace_seconds ?? 3600) * 1000
            ? "ok"
            : "missing";
        })()
      : "pending";
    const pulseUrl = `${window.location.origin}/api/heartbeat/${monitor.token}`;
    return (
      <Card title="Heartbeat" style={{ marginTop: 16 }}>
        <Row gutter={[16, 16]}>
          <Col xs={12} sm={8} md={4}>
            <Statistic
              title="Último pulso"
              value={
                monitor.last_seen_at
                  ? dayjs(monitor.last_seen_at).fromNow()
                  : "Nunca"
              }
              valueStyle={{
                fontSize: 18,
                color: hbStatus === "ok" ? "#22c55e" : "#ef4444",
              }}
            />
          </Col>
          <Col xs={12} sm={8} md={4}>
            <Statistic
              title="Periodo de gracia"
              value={`${monitor.grace_seconds ?? 3600}s`}
              valueStyle={{ fontSize: 18 }}
            />
          </Col>
          <Col xs={12} sm={8} md={4}>
            <Statistic
              title="Estado"
              value={
                hbStatus === "ok"
                  ? "OK"
                  : hbStatus === "missing"
                    ? "Perdido"
                    : "Pendiente"
              }
              valueStyle={{
                fontSize: 18,
                color:
                  hbStatus === "ok"
                    ? "#22c55e"
                    : hbStatus === "missing"
                      ? "#ef4444"
                      : "#f59e0b",
              }}
            />
          </Col>
          <Col xs={12} sm={8} md={4}>
            <Statistic
              title="Token"
              value={monitor.token ? `${monitor.token.slice(0, 12)}...` : "—"}
              valueStyle={{ fontSize: 14, color: "#888" }}
            />
          </Col>
        </Row>
        <div style={{ marginTop: 8 }}>
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            URL de pulso:{" "}
            <Typography.Text code style={{ fontSize: 12 }}>
              {pulseUrl}
            </Typography.Text>
          </Typography.Text>
        </div>
      </Card>
    );
  }

  return (
    <Card title="Estadísticas" style={{ marginTop: 16 }} loading={loading}>
      <Row gutter={[16, 16]}>
        <Col xs={12} sm={8} md={4}>
          <Statistic
            title="Latencia 24h"
            value={stats.latency24h ?? 0}
            suffix="ms"
            precision={0}
            valueStyle={{
              color:
                stats.latency24h !== null && stats.latency24h > 1000
                  ? "#ef4444"
                  : "#22c55e",
              fontSize: 22,
            }}
          />
        </Col>
        <Col xs={12} sm={8} md={4}>
          <Statistic
            title="Uptime 24h"
            value={stats.uptime24h ?? 0}
            suffix="%"
            precision={2}
            valueStyle={{
              color:
                stats.uptime24h !== null && stats.uptime24h < 99
                  ? "#ef4444"
                  : "#22c55e",
              fontSize: 22,
            }}
          />
        </Col>
        <Col xs={12} sm={8} md={4}>
          <Statistic
            title="Uptime 30d"
            value={stats.uptime30d ?? 0}
            suffix="%"
            precision={2}
            valueStyle={{
              color:
                stats.uptime30d !== null && stats.uptime30d < 99
                  ? "#ef4444"
                  : "#22c55e",
              fontSize: 22,
            }}
          />
        </Col>
        <Col xs={12} sm={8} md={4}>
          <Statistic
            title="Uptime 7d"
            value={stats.uptime7d ?? 0}
            suffix="%"
            precision={2}
            valueStyle={{
              color:
                stats.uptime7d !== null && stats.uptime7d < 99
                  ? "#ef4444"
                  : "#22c55e",
              fontSize: 22,
            }}
          />
        </Col>
        <Col xs={12} sm={8} md={4}>
          <Statistic
            title="Caducidad certificado"
            value={certDaysLeft !== null ? `${certDaysLeft} días` : "—"}
            valueStyle={{
              fontSize: 22,
              color:
                certDaysLeft !== null && certDaysLeft < 30
                  ? "#ef4444"
                  : certDaysLeft !== null && certDaysLeft < 60
                    ? "#facc15"
                    : "#22c55e",
            }}
          />
        </Col>
        {certExpiry && (
          <Col xs={12} sm={8} md={4}>
            <Statistic
              title="Expira el"
              value={dayjs(certExpiry).format("DD/MM/YYYY")}
              valueStyle={{ fontSize: 16, color: "#888" }}
            />
          </Col>
        )}
      </Row>
    </Card>
  );
}

/**
 * Roving tabindex for a horizontal bar chart (D2). A chart is a single Tab stop:
 * only the active bar has `tabIndex={0}`, every other bar has `-1`. ←/→ move the
 * active bar, Home/End jump to the first/last one, and focus follows the active
 * bar so the `Tooltip` (trigger `focus`) reveals its detail without a mouse.
 *
 * `resetKey` identifies the current range/filter: when it changes the whole bar
 * set is replaced, so the active stop resets to the first bar. The index is also
 * clamped to `barCount` so it can never point outside the rendered bars.
 */
function useRovingBarFocus(barCount: number, resetKey: string | number) {
  const [activeIndex, setActiveIndex] = useState(0);
  const barRefs = useRef<(HTMLDivElement | null)[]>([]);

  // Range/filter changed: back to the first bar. No `.focus()` on purpose — the
  // user is normally still on the range selector, and stealing focus from it
  // would break that interaction. The tab stop is repositioned, not the focus.
  useEffect(() => {
    setActiveIndex(0);
  }, [resetKey]);

  // Same range, refreshed data: the series may get shorter, so clamp the index
  // instead of resetting, keeping the active bar as close as possible.
  useEffect(() => {
    setActiveIndex((prev) =>
      barCount === 0 ? 0 : Math.min(prev, barCount - 1),
    );
  }, [barCount]);

  const focusBar = useCallback((index: number) => {
    setActiveIndex(index);
    barRefs.current[index]?.focus();
  }, []);

  const handleKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (barCount === 0) return;
      const last = barCount - 1;
      let next: number | null = null;
      if (e.key === "ArrowRight") next = Math.min(activeIndex + 1, last);
      else if (e.key === "ArrowLeft") next = Math.max(activeIndex - 1, 0);
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = last;
      if (next === null) return;
      // Arrow/Home/End are handled by the chart, not the page.
      e.preventDefault();
      focusBar(next);
    },
    [activeIndex, barCount, focusBar],
  );

  return { activeIndex, barRefs, handleKeyDown };
}

// ── Shared legend: decodes the non-chromatic channel (hatch + top edge) so the
// timeline stays readable without colour perception (R1). ──
function StatusPatternLegend() {
  return (
    <div
      style={{
        marginTop: 8,
        display: "flex",
        gap: 12,
        flexWrap: "wrap",
        fontSize: 11,
        color: "#888",
        alignItems: "center",
      }}
    >
      <span style={{ fontWeight: 500, color: "#555" }}>Estado (patrón):</span>
      {Object.entries(STATUS_STYLES).map(([key, s]) => (
        <span
          key={key}
          style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
        >
          <span
            aria-hidden="true"
            style={{
              width: 16,
              height: 12,
              boxSizing: "border-box",
              backgroundColor: s.color,
              backgroundImage: s.pattern,
              borderTop: s.borderTop,
              borderRadius: 2,
            }}
          />
          {s.label}
        </span>
      ))}
    </div>
  );
}

function HeartbeatChart({
  buckets,
  rangeKey,
}: {
  buckets: TimelineBucket[];
  rangeKey: number;
}) {
  const range = RANGE_OPTIONS[rangeKey];

  const pulses = buckets.filter((b) => b.count > 0);
  const totalPulses = pulses.reduce((sum, b) => sum + b.count, 0);

  const MAX_BARS = 150;
  const visibleBars = Math.min(buckets.length, MAX_BARS);
  const { activeIndex, barRefs, handleKeyDown } = useRovingBarFocus(
    visibleBars,
    range.bucketSeconds,
  );

  if (buckets.length === 0)
    return (
      <Text type="secondary">Sin datos en {range.labelLong.toLowerCase()}</Text>
    );

  const bars = buckets.length > MAX_BARS ? buckets.slice(-MAX_BARS) : buckets;
  const labelInterval = Math.max(1, Math.floor(bars.length / 6));

  return (
    <div>
      <div
        onKeyDown={handleKeyDown}
        style={{ display: "flex", gap: 1, alignItems: "flex-end", height: 60 }}
      >
        {bars.map((b, i) => {
          const hasPulse = b.count > 0;
          const style = statusStyle(hasPulse ? "up" : "no_data");
          const tooltipTitle = hasPulse
            ? `Pulso recibido · ${b.count} checks · ${formatBucketTime(b.bucket_start, range.bucketSeconds)}`
            : `Sin pulso · ${formatBucketTime(b.bucket_start, range.bucketSeconds)}`;
          return (
            <Tooltip
              key={i}
              title={tooltipTitle}
              trigger={["hover", "focus"]}
            >
              <div
                ref={(el) => {
                  barRefs.current[i] = el;
                }}
                className="timeline-bar"
                role="img"
                tabIndex={i === activeIndex ? 0 : -1}
                aria-label={tooltipTitle}
                style={{
                  flex: "1 1 0",
                  minWidth: 2,
                  height: hasPulse ? "100%" : "20%",
                  boxSizing: "border-box",
                  backgroundColor: style.color,
                  backgroundImage: style.pattern,
                  borderTop: style.borderTop,
                  borderRadius: "1px 1px 0 0",
                  cursor: "pointer",
                }}
              />
            </Tooltip>
          );
        })}
      </div>
      {/* Time axis labels */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          marginTop: 4,
          fontSize: 10,
          color: "#888",
        }}
      >
        {bars.length > 0 && (
          <>
            <span>
              {formatBucketTime(bars[0].bucket_start, range.bucketSeconds)}
            </span>
            {Array.from(
              { length: Math.min(5, Math.floor(bars.length / labelInterval)) },
              (_, i) => {
                const idx = Math.min((i + 1) * labelInterval, bars.length - 1);
                return (
                  <span key={i}>
                    {formatBucketTime(
                      bars[idx].bucket_start,
                      range.bucketSeconds,
                    )}
                  </span>
                );
              },
            )}
            <span>
              {formatBucketTime(
                bars[bars.length - 1].bucket_start,
                range.bucketSeconds,
              )}
            </span>
          </>
        )}
      </div>
      {/* Stats row */}
      <div
        style={{
          marginTop: 8,
          display: "flex",
          gap: 16,
          flexWrap: "wrap",
          fontSize: 12,
          color: "#888",
        }}
      >
        <span>
          <HeartOutlined /> {totalPulses} pulsos recibidos
        </span>
        <span>
          <ClockCircleOutlined /> {range.labelLong.toLowerCase()}
        </span>
      </div>
      {/* Legend */}
      <div
        style={{
          marginTop: 8,
          display: "flex",
          gap: 16,
          flexWrap: "wrap",
          fontSize: 11,
          color: "#888",
          alignItems: "center",
        }}
      >
        <span style={{ fontWeight: 500, color: "#555" }}>Pulso:</span>
        <span style={{ color: statusStyle("up").color }}>■ Recibido</span>
        <span style={{ color: statusStyle("no_data").color }}>
          ■ Sin pulso
        </span>
      </div>
      <StatusPatternLegend />
    </div>
  );
}

function HealthLatencyChart({
  buckets,
  rangeKey,
}: {
  buckets: TimelineBucket[];
  rangeKey: number;
}) {
  const range = RANGE_OPTIONS[rangeKey];

  const bucketsWithData = buckets.filter(isAttributableBucket);
  const uptime =
    bucketsWithData.length > 0
      ? Math.round(
          (bucketsWithData.reduce((sum, b) => sum + b.up_pct, 0) /
            bucketsWithData.length) *
            100,
        ) / 100
      : null;

  const MAX_BARS = 150;
  const visibleBars = Math.min(buckets.length, MAX_BARS);
  const { activeIndex, barRefs, handleKeyDown } = useRovingBarFocus(
    visibleBars,
    range.bucketSeconds,
  );

  if (buckets.length === 0)
    return (
      <Text type="secondary">Sin datos en {range.labelLong.toLowerCase()}</Text>
    );

  const maxRt = Math.max(...buckets.map((b) => b.avg_response_time_ms), 1);
  const bars = buckets.length > MAX_BARS ? buckets.slice(-MAX_BARS) : buckets;
  const labelInterval = Math.max(1, Math.floor(bars.length / 6));

  return (
    <div>
      <div
        onKeyDown={handleKeyDown}
        style={{ display: "flex", gap: 1, alignItems: "flex-end", height: 120 }}
      >
        {bars.map((b, i) => {
          const pct = (b.avg_response_time_ms / maxRt) * 100;
          const style = statusStyle(b.dominant_status);
          const color = healthColor(b.up_pct, b.dominant_status);
          const tooltipTitle =
            b.dominant_status === "no_data"
              ? `Sin datos · ${formatBucketTime(b.bucket_start, range.bucketSeconds)}`
              : b.dominant_status === "indeterminate"
                ? // No attributable checks in this bucket: its up_pct (0) and latency
                  // are not the target's fault (D8), so showing them would mislead —
                  // but the check count is factual and stays in the accessible name.
                  `INDETERMINATE · ${b.count} checks · ${formatBucketTime(b.bucket_start, range.bucketSeconds)}`
                : `${b.dominant_status.toUpperCase()} · ${b.up_pct.toFixed(1)}% UP · ` +
                  `${b.avg_response_time_ms.toFixed(0)}ms media · ` +
                  `${b.count} checks · ${formatBucketTime(b.bucket_start, range.bucketSeconds)}`;
          return (
            <Tooltip
              key={i}
              title={tooltipTitle}
              trigger={["hover", "focus"]}
            >
              <div
                ref={(el) => {
                  barRefs.current[i] = el;
                }}
                className="timeline-bar"
                role="img"
                tabIndex={i === activeIndex ? 0 : -1}
                aria-label={tooltipTitle}
                style={{
                  flex: "1 1 0",
                  minWidth: 2,
                  // Floor raised so the hatch + top edge stay perceptible on the
                  // shortest bars (latency ≈ 0) — R1.
                  height: `${Math.max(pct, 6)}%`,
                  boxSizing: "border-box",
                  backgroundColor: color,
                  backgroundImage: style.pattern,
                  borderTop: style.borderTop,
                  borderRadius: "1px 1px 0 0",
                  cursor: "pointer",
                  transition: "opacity 0.15s",
                  opacity: b.up_pct < 50 ? 1 : 0.85,
                }}
                onMouseEnter={(e) => (e.currentTarget.style.opacity = "1")}
                onMouseLeave={(e) => {
                  e.currentTarget.style.opacity = b.up_pct < 50 ? "1" : "0.85";
                }}
              />
            </Tooltip>
          );
        })}
      </div>
      {/* Time axis labels */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          marginTop: 4,
          fontSize: 10,
          color: "#888",
        }}
      >
        {bars.length > 0 && (
          <>
            <span>
              {formatBucketTime(bars[0].bucket_start, range.bucketSeconds)}
            </span>
            {Array.from(
              { length: Math.min(5, Math.floor(bars.length / labelInterval)) },
              (_, i) => {
                const idx = Math.min((i + 1) * labelInterval, bars.length - 1);
                return (
                  <span key={i}>
                    {formatBucketTime(
                      bars[idx].bucket_start,
                      range.bucketSeconds,
                    )}
                  </span>
                );
              },
            )}
            <span>
              {formatBucketTime(
                bars[bars.length - 1].bucket_start,
                range.bucketSeconds,
              )}
            </span>
          </>
        )}
      </div>
      {/* Stats row */}
      <div
        style={{
          marginTop: 8,
          display: "flex",
          gap: 16,
          flexWrap: "wrap",
          fontSize: 12,
          color: "#888",
        }}
      >
        <span>
          <BarChartOutlined /> {bars.length} bloques · pico: {maxRt.toFixed(0)}
          ms
        </span>
        <span>
          <ClockCircleOutlined /> {range.labelLong.toLowerCase()}
        </span>
        {uptime !== null && (
          <span
            style={{
              color:
                uptime >= 99
                  ? "#22c55e"
                  : uptime >= 95
                    ? "#4ade80"
                    : uptime >= 90
                      ? "#facc15"
                      : "#ef4444",
              fontWeight: 600,
            }}
          >
            Uptime: {uptime.toFixed(2)}%
          </span>
        )}
      </div>
      {/* Dual legend */}
      <div
        style={{
          marginTop: 8,
          display: "flex",
          gap: 16,
          flexWrap: "wrap",
          fontSize: 11,
          color: "#888",
          alignItems: "center",
        }}
      >
        <span style={{ fontWeight: 500, color: "#555" }}>Salud (color):</span>
        <span style={{ color: "#22c55e" }}>■ ≥99%</span>
        <span style={{ color: "#86efac" }}>■ ≥90%</span>
        <span style={{ color: "#facc15" }}>■ ≥75%</span>
        <span style={{ color: "#fb923c" }}>■ ≥50%</span>
        <span style={{ color: "#ef4444" }}>■ {"<50%"}</span>
        <span style={{ color: statusStyle("no_data").color }}>
          ■ Sin datos
        </span>
        <span style={{ marginLeft: 8, fontWeight: 500, color: "#555" }}>
          Latencia (altura):
        </span>
        <span>▮ más alto = más lento</span>
      </div>
      <StatusPatternLegend />
    </div>
  );
}

export default function MonitorDetail() {
  const { id } = useParams();
  const navigate = useNavigate();
  const [monitor, setMonitor] = useState<Monitor | null>(null);
  const [monitorLoading, setMonitorLoading] = useState(true);
  const [checks, setChecks] = useState<CheckResult[]>([]);
  const [buckets, setBuckets] = useState<TimelineBucket[]>([]);
  const [loading, setLoading] = useState(true);
  const [rangeKey, setRangeKey] = useState(3); // default: 24h
  const [retentionDays, setRetentionDays] = useState<number | null>(null);
  const [showErrorsOnly, setShowErrorsOnly] = useState(true);
  const [latestCheck, setLatestCheck] = useState<CheckResult | null>(null);

  // Load retention setting
  useEffect(() => {
    fetchSetting("retention_days")
      .then((d) => {
        setRetentionDays(d.value ? parseInt(d.value) : 30);
      })
      .catch(() => setRetentionDays(30));
  }, []);

  // Filter range options based on retention
  const availableRanges = useMemo(() => {
    if (!retentionDays) return RANGE_OPTIONS;
    return RANGE_OPTIONS.filter((opt) => {
      if (opt.days && opt.days > retentionDays) return false;
      if (opt.hours && opt.hours > retentionDays * 24) return false;
      return true;
    });
  }, [retentionDays]);

  // Reset rangeKey if current selection exceeds available
  useEffect(() => {
    if (retentionDays && rangeKey >= availableRanges.length) {
      setRangeKey(3); // fallback to 24h
    }
  }, [retentionDays, rangeKey, availableRanges.length]);

  // Pagination state for checks table
  const [checksPage, setChecksPage] = useState(1);
  const [checksPerPage, setChecksPerPage] = useState(20);
  const [checksTotal, setChecksTotal] = useState(0);
  const [checksTotalPages, setChecksTotalPages] = useState(0);

  // Edit modal state
  const [editModalOpen, setEditModalOpen] = useState(false);
  const [selectedType, setSelectedType] = useState<string>("http");
  const [notifiers, setNotifiers] = useState<{ id: string; name: string }[]>(
    [],
  );
  const [editForm] = Form.useForm();

  const range = availableRanges[rangeKey] ?? RANGE_OPTIONS[3];

  // ── Load monitor data ──
  useEffect(() => {
    if (!id) return;
    setMonitorLoading(true);
    fetchMonitor(id)
      .then(setMonitor)
      .catch(() => setMonitor(null))
      .finally(() => setMonitorLoading(false));
  }, [id]);

  // ── Load timeline buckets ──
  useEffect(() => {
    if (!id) return;
    const params: Record<string, number> = {
      bucket_seconds: range.bucketSeconds,
    };
    if (range.hours != null) {
      (params as { hours: number; bucket_seconds: number }).hours = range.hours;
    } else if (range.days != null) {
      (params as { days: number; bucket_seconds: number }).days = range.days;
    }
    fetchTimelineBuckets(
      id,
      params as { bucket_seconds: number } & (
        | { hours: number }
        | { days: number }
      ),
    )
      .then(({ buckets: b }) => setBuckets(b))
      .catch(() => setBuckets([]));
  }, [id, rangeKey, range.bucketSeconds, range.hours, range.days]);

  // ── Load checks ──
  const loadChecks = useCallback(
    async (cp: number, cpp: number, errorsOnly?: boolean) => {
      if (!id) return;
      setLoading(true);
      try {
        const statusFilter =
          (errorsOnly ?? showErrorsOnly) ? "down,error,indeterminate" : undefined;
        const checksData = await fetchChecks(id, cp, cpp, statusFilter);
        setChecks(checksData.checks);
        setChecksPage(checksData.page);
        setChecksPerPage(checksData.per_page);
        setChecksTotal(checksData.total);
        setChecksTotalPages(checksData.total_pages);
      } catch {
        // ignore
      }
      setLoading(false);
    },
    [id, showErrorsOnly],
  );

  // Refs for the current pagination / filter values so a single SSE hook can reload
  // the checks table using the user's active page, size and errors-only filter
  // without needing them in the callbacks' dependency arrays.
  const checksPageRef = useRef(checksPage);
  checksPageRef.current = checksPage;
  const checksPerPageRef = useRef(checksPerPage);
  checksPerPageRef.current = checksPerPage;
  const showErrorsOnlyRef = useRef(showErrorsOnly);
  showErrorsOnlyRef.current = showErrorsOnly;

  const loadDataRef = useRef(loadChecks);
  loadDataRef.current = loadChecks;

  // Shared full reload used by both the per-check SSE event and the resync.
  // Uses refs for `id` and `range` so the callbacks stay stable across renders
  // and the single `useSse` connection is not re-established.
  const idRef = useRef(id);
  idRef.current = id;
  const rangeRef = useRef(range);
  rangeRef.current = range;

  // Core refresh shared by both reload paths: monitor + timeline buckets +
  // checks table (respecting the user's current pagination / errors-only filter).
  // When `includeLatestCheck` is true it also re-fetches the latest check
  // unfiltered, which is needed by the paths that have no check payload at hand
  // (SSE resync, where events were dropped, and the 60s fallback poll). The
  // per-check SSE path passes `false`: the event already carries every field the
  // optimistic update needs, so an extra /checks?limit=1 round-trip per check is
  // wasted.
  const refreshData = useCallback((includeLatestCheck: boolean) => {
    const currentId = idRef.current;
    if (!currentId) return;
    const currentRange = rangeRef.current;

    fetchMonitor(currentId).then(m => setMonitor(m)).catch(() => {});
    // Re-fetch timeline
    const params: Record<string, number> = {
      bucket_seconds: currentRange.bucketSeconds,
    };
    if (currentRange.hours != null) {
      (params as { hours: number; bucket_seconds: number }).hours = currentRange.hours;
    } else if (currentRange.days != null) {
      (params as { days: number; bucket_seconds: number }).days = currentRange.days;
    }
    fetchTimelineBuckets(
      currentId,
      params as { bucket_seconds: number } & ({ hours: number } | { days: number }),
    ).then(({ buckets: b }) => setBuckets(b)).catch(() => {});
    if (includeLatestCheck) {
      // Re-fetch latest check (unfiltered) for accuracy
      fetchChecks(currentId, 1, 1).then(data => {
        if (data.checks.length > 0) setLatestCheck(data.checks[0]);
      }).catch(() => {});
    }
    // Re-fetch checks table (filtered) using the user's current pagination / filter
    loadDataRef.current(
      checksPageRef.current,
      checksPerPageRef.current,
      showErrorsOnlyRef.current,
    );
  }, []);

  // Full reload (monitor + timeline + latest check + checks table). Used by the
  // SSE resync (dropped events) and by the 60s fallback poll below.
  const reloadAll = useCallback(() => {
    refreshData(true);
  }, [refreshData]);

  // SSE: real-time check events for this monitor. Single connection handles both
  // per-check events and resyncs.
  useSse(
    useCallback((event) => {
      if (event.monitor_id !== id || !id) return;
      // Update latestCheck from the SSE event immediately (before the refresh
      // resolves). The event carries status, response_time_ms, error_message,
      // error_kind and checked_at, but NOT the TLS certificate fields: preserve
      // the previously known values instead of blanking them, since the light
      // refresh below does not re-fetch the latest check. Cert data is therefore
      // refreshed by the mount fetch, the resync and the 60s fallback poll.
      setLatestCheck(prev => ({
        id: prev?.id ?? 0,
        monitor_id: event.monitor_id,
        status: event.status,
        // Best-effort: the SSE event carries no status_code and nothing renders
        // it from `latestCheck` (the checks table reads it from its own rows), so
        // keep the last known value rather than blanking it.
        status_code: prev?.status_code ?? null,
        response_time_ms: event.response_time_ms,
        error_message: event.error_message,
        // `?? null` guards against a payload missing the key (undefined would
        // leak into a `string | null` field).
        error_kind: event.error_kind ?? null,
        network_health: event.network_health ?? null,
        checked_at: event.checked_at,
        tls_cert_expires_at: prev?.tls_cert_expires_at ?? null,
        tls_cert_days_left: prev?.tls_cert_days_left ?? null,
      }));
      // Light refresh: monitor + timeline + checks table only. No extra fetch of
      // the latest check — the event above is fresher than any API response.
      refreshData(false);
    }, [id, refreshData]),
    // SSE resync — backend dropped events; re-execute the full reload (the
    // latest check is unknown here, so it must be re-fetched).
    useCallback(() => { reloadAll(); }, [reloadAll]),
  );

  // Fallback poll every 60s: keeps `latestCheck` fresh (the TLS certificate
  // fields are not part of the SSE event, so a certificate renewal would
  // otherwise leave a stale — possibly false and permanent — "expires soon"
  // warning) and covers an SSE connection that dropped without a resync.
  // Full reload, i.e. it does re-fetch the latest check. Same pattern as
  // Dashboard; `reloadAll` is stable, so the interval and the single SSE
  // connection are created once.
  useEffect(() => {
    const interval = setInterval(() => reloadAll(), 60_000);
    return () => clearInterval(interval);
  }, [reloadAll]);

  // Initial checks load
  useEffect(() => {
    loadChecks(checksPage, checksPerPage, showErrorsOnly);
  }, [loadChecks, showErrorsOnly]);

  // Fetch latest check (unfiltered) for status display
  useEffect(() => {
    if (!id) return;
    fetchChecks(id, 1, 1).then(data => {
      if (data.checks.length > 0) {
        setLatestCheck(data.checks[0]);
      }
    }).catch(() => {});
  }, [id]);

  // ── Edit handlers ──
  const openEdit = () => {
    if (!monitor) return;
    fetchNotifiers()
      .then((nData) => {
        setNotifiers(nData.notifiers.map((n) => ({ id: n.id, name: n.name })));
      })
      .catch(() => {});
    setSelectedType(monitor.type);
    editForm.setFieldsValue({
      name: monitor.name,
      type: monitor.type,
      target: monitor.target,
      interval_minutes: Math.round(monitor.interval_seconds / 60),
      timeout_seconds: monitor.timeout_seconds,
      enabled: monitor.enabled,
      notifier_id: monitor.notifier_id ?? undefined,
      confirmations_required: (monitor as any).confirmations_required ?? 0,
      config: monitor.config_json ?? {},
      latency_threshold_ms: monitor.latency_threshold_ms ?? undefined,
      message_template_down: monitor.message_template_down,
      message_template_latency: monitor.message_template_latency,
      message_template_up: monitor.message_template_up,
      message_template_expiry: monitor.message_template_expiry,
    });
    setEditModalOpen(true);
  };

  const handleSave = async () => {
    if (!id) return;
    try {
      const values = await editForm.validateFields();
      const payload = {
        name: values.name,
        type: values.type,
        target: values.target,
        interval_seconds: values.interval_minutes * 60,
        timeout_seconds: values.timeout_seconds,
        enabled: values.enabled,
        notifier_id: values.notifier_id || null,
        confirmations_required: values.confirmations_required ?? 0,
        config: (values.config ?? {}) as any,
        latency_threshold_ms: values.latency_threshold_ms != null
          ? values.latency_threshold_ms
          : null,
        message_template_down: values.message_template_down || null,
        message_template_latency: values.message_template_latency || null,
        message_template_up: values.message_template_up || null,
        message_template_expiry: values.message_template_expiry || null,
      };
      await updateMonitor(id, payload);
      message.success("Monitor actualizado");
      setEditModalOpen(false);
      // Reload monitor data
      const updated = await fetchMonitor(id);
      setMonitor(updated);
    } catch (err: unknown) {
      if (err && typeof err === "object" && "errorFields" in err) return;
      message.error("Error al guardar");
    }
  };

  if (monitorLoading)
    return (
      <div style={{ textAlign: "center", padding: 40 }}>
        <Spin size="large" />
      </div>
    );
  if (!monitor)
    return (
      <Typography.Text type="danger">Monitor no encontrado</Typography.Text>
    );

  // ── Common view for all monitor types (including heartbeat) ──

  const isHeartbeat = monitor.type === "heartbeat";

  const checksColumns = [
    {
      title: "Estado",
      dataIndex: "status",
      key: "status",
      render: (s: string) => (
        <Tag color={STATUS_TAG[s]?.color}>{STATUS_TAG[s]?.text ?? s}</Tag>
      ),
    },
    ...(isHeartbeat
      ? []
      : [
          {
            title: "Código",
            dataIndex: "status_code",
            key: "code",
            width: 80,
            render: (v: number | null) => v ?? "—",
          },
          {
            title: "Latencia",
            dataIndex: "response_time_ms",
            key: "latency",
            width: 100,
            render: (v: number) => `${v} ms`,
          },
          {
            title: "Error",
            dataIndex: "error_message",
            key: "error",
            ellipsis: true,
            render: (v: string | null) => v ?? "—",
          },
          {
            // Machine-readable cause, e.g. "connect_refused". Discreet: empty when
            // the backend reports no attributable cause.
            title: "Causa",
            dataIndex: "error_kind",
            key: "error_kind",
            width: 140,
            ellipsis: true,
            render: (v: string | null) =>
              v ? (
                <Text type="secondary" style={{ fontSize: 12 }}>
                  {v}
                </Text>
              ) : null,
          },
          {
            title: "Red",
            dataIndex: "network_health",
            key: "network_health",
            width: 80,
            render: (v: string | null) => {
              switch (v) {
                case "healthy":
                  return <Tag color="green">sano</Tag>;
                case "dns_degraded":
                  return <Tag color="gold">DNS degradado</Tag>;
                case "down":
                  return <Tag color="red">sin red</Tag>;
                case "unknown":
                  return <Tag color="default">desconocida</Tag>;
                default:
                  return <Text type="secondary" style={{ fontSize: 12 }}>—</Text>;
              }
            },
          },
        ]),
    {
      title: "Fecha",
      dataIndex: "checked_at",
      key: "date",
      width: 160,
      render: (v: string) => dayjs(v).format("DD/MM/YYYY HH:mm:ss"),
    },
  ];

  return (
    <div>
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
        }}
      >
        <Title level={3} style={{ margin: 0 }}>
          {monitor.name}
        </Title>
        <Space>
          <Button icon={<EditOutlined />} onClick={openEdit}>
            Editar
          </Button>
        </Space>
      </div>

      <Descriptions column={3} style={{ marginTop: 16 }}>
        <Descriptions.Item label="Tipo">{monitor.type}</Descriptions.Item>
        <Descriptions.Item label="Target">{monitor.target}</Descriptions.Item>
        <Descriptions.Item label="Estado">
          {monitor.type === "heartbeat" ? (
            (() => {
              const hbStatus = monitor.last_seen_at
                ? Date.now() - new Date(monitor.last_seen_at).getTime() <
                  (monitor.grace_seconds ?? 3600) * 1000
                  ? "ok"
                  : "missing"
                : "pending";
              const cfg =
                hbStatus === "ok"
                  ? { color: "green", text: "OK" }
                  : hbStatus === "missing"
                    ? { color: "red", text: "Perdido" }
                    : { color: "orange", text: "Pendiente" };
              return <Tag color={cfg.color}>{cfg.text}</Tag>;
            })()
          ) : (
            <Tooltip
              title={latestCheck?.status === 'indeterminate'
                ? indeterminateTooltip(latestCheck?.network_health)
                : undefined}
            >
              <Tag
                color={
                  latestCheck ? STATUS_TAG[latestCheck.status]?.color : "default"
                }
              >
                {latestCheck
                  ? (STATUS_TAG[latestCheck.status]?.text ?? "—")
                  : "Sin datos"}
              </Tag>
            </Tooltip>
          )}
        </Descriptions.Item>
      </Descriptions>

      {/* Stats card */}
      <MonitorStats monitor={monitor} latestCheck={latestCheck} />

      {/* Health Chart */}
      <Card style={{ marginTop: 16 }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            marginBottom: 12,
          }}
        >
          <Text strong>
            <BarChartOutlined />{" "}
            {monitor.type === "heartbeat" ? "Health" : "Health & Latency"}
          </Text>
          <Space size={4} wrap>
            {availableRanges.map((opt, i) => (
              <Tooltip key={opt.label} title={opt.labelLong}>
                <Button
                  size="small"
                  type={rangeKey === i ? "primary" : "default"}
                  onClick={() => setRangeKey(i)}
                >
                  {opt.label}
                </Button>
              </Tooltip>
            ))}
          </Space>
        </div>
        {monitor.type === "heartbeat" ? (
          <HeartbeatChart buckets={buckets} rangeKey={rangeKey} />
        ) : (
          <HealthLatencyChart buckets={buckets} rangeKey={rangeKey} />
        )}
      </Card>

      {/* History table */}
      <Card
        title={
          <Space>
            <span>Histórico</span>
            <Segmented
              value={showErrorsOnly ? "errors" : "all"}
              options={[
                { value: "errors", label: "Solo errores" },
                { value: "all", label: "Todos" },
              ]}
              onChange={(val) => {
                setShowErrorsOnly(val === "errors");
                setChecksPage(1);
              }}
            />
          </Space>
        }
        style={{ marginTop: 16 }}
      >
        <Table
          dataSource={checks}
          columns={checksColumns}
          rowKey="id"
          pagination={{
            current: checksPage,
            pageSize: checksPerPage,
            total: checksTotal,
            showSizeChanger: true,
            pageSizeOptions: ["10", "20", "50", "100"],
            showTotal: (total, range) =>
              `${range[0]}-${range[1]} de ${total} checks (pág. ${checksPage} de ${checksTotalPages})`,
            onChange: (p, ps) => loadChecks(p, ps, showErrorsOnly),
          }}
          size="small"
        />
      </Card>

      {/* Edit modal */}
      <Modal
        title="Editar monitor"
        open={editModalOpen}
        onOk={handleSave}
        onCancel={() => setEditModalOpen(false)}
        width={600}
      >
        <Form
          form={editForm}
          layout="vertical"
          onValuesChange={(changedValues) => {
            if ("type" in changedValues) {
              setSelectedType(changedValues.type);
            }
          }}
        >
          <Tabs>
            <Tabs.TabPane tab="General" key="general">
              <Form.Item
                name="name"
                label="Nombre"
                rules={[{ required: true }]}
              >
                <Input />
              </Form.Item>
              <Form.Item name="type" label="Tipo" rules={[{ required: true }]}>
                <Select options={MONITOR_TYPES} />
              </Form.Item>
              <Form.Item
                name="target"
                label="Target"
                rules={[{ required: true }]}
                extra={(() => {
                  if (selectedType === "http")
                    return "URL completa, ej: https://ejemplo.com";
                  if (selectedType === "tls")
                    return "host o host:puerto (sin https://), ej: atareao.es";
                  if (selectedType === "tcp")
                    return "host:puerto, ej: ejemplo.com:443";
                  if (selectedType === "ping")
                    return "IP o dominio, ej: 8.8.8.8";
                  return "URL, host:puerto, o IP";
                })()}
              >
                <Input
                  placeholder={(() => {
                    if (selectedType === "tls") return "atareao.es";
                    if (selectedType === "tcp") return "ejemplo.com:443";
                    if (selectedType === "ping") return "8.8.8.8";
                    return "https://ejemplo.com";
                  })()}
                />
              </Form.Item>
              <Space style={{ width: "100%" }} size="large">
                <Form.Item name="interval_minutes" label="Intervalo (min)">
                  <InputNumber
                    min={1}
                    max={1440}
                    style={{ width: "100%" }}
                    addonAfter="min"
                  />
                </Form.Item>
                <Form.Item name="timeout_seconds" label="Timeout (s)">
                  <InputNumber min={1} max={120} />
                </Form.Item>
                <Form.Item name="confirmations_required" label="Confirmaciones">
                  <InputNumber min={0} max={10} />
                </Form.Item>
              </Space>
              <Space style={{ width: "100%" }} size="large">
                <Form.Item
                  name="enabled"
                  label="Habilitado"
                  valuePropName="checked"
                >
                  <Switch />
                </Form.Item>
                <Form.Item
                  name="notifier_id"
                  label="Notificador"
                  style={{ minWidth: 200 }}
                >
                  <Select
                    allowClear
                    placeholder="Ninguno"
                    options={notifiers.map((n) => ({
                      value: n.id,
                      label: n.name,
                    }))}
                  />
                </Form.Item>
              </Space>
              <Form.Item
                name="latency_threshold_ms"
                label="Umbral de latencia (ms)"
                tooltip="Si la latencia supera este valor estando UP, se envía una notificación de latencia alta. Déjalo vacío para desactivar."
              >
                <InputNumber
                  style={{ width: "100%" }}
                  placeholder="Ej: 500 (vacío = desactivado)"
                />
              </Form.Item>
            </Tabs.TabPane>
            <Tabs.TabPane tab="Específico" key="specific">
              {CONFIG_FIELDS[selectedType]?.length > 0 ? (
                CONFIG_FIELDS[selectedType].map((field) => (
                  <Form.Item
                    key={field.name}
                    name={["config", field.name]}
                    label={field.label}
                    valuePropName={
                      field.type === "boolean" ? "checked" : undefined
                    }
                    tooltip={field.tooltip}
                  >
                    {field.type === "select" ? (
                      <Select
                        options={
                          field.options ??
                          ["GET", "HEAD", "POST"].map((v) => ({
                            value: v,
                            label: v,
                          }))
                        }
                      />
                    ) : field.type === "number" ? (
                      <InputNumber style={{ width: "100%" }} />
                    ) : field.type === "boolean" ? (
                      <Switch />
                    ) : (
                      <Input />
                    )}
                  </Form.Item>
                ))
              ) : (
                <Typography.Text type="secondary">
                  No hay opciones específicas para este tipo de monitor.
                </Typography.Text>
              )}
            </Tabs.TabPane>
            <Tabs.TabPane tab="Plantillas" key="templates">
              <div style={{ marginBottom: 16 }}>
                <Typography.Text type="secondary">
                  Las plantillas usan sintaxis Jinja2. Variables disponibles:{" "}
                  <code>{"{{ monitor_name }}"}</code>,{" "}
                  <code>{"{{ target }}"}</code>,{" "}
                  <code>{"{{ response_time_ms }}"}</code>,{" "}
                  <code>{"{{ error_message }}"}</code>,{" "}
                  <code>{"{{ status_code }}"}</code>,{" "}
                  <code>{"{{ days_left }}"}</code>,{" "}
                  <code>{"{{ expiry_threshold_days }}"}</code>
                </Typography.Text>
                <br />
                <Button
                  type="link"
                  icon={<SettingOutlined />}
                  onClick={() => navigate("/settings")}
                >
                  Configurar plantillas por defecto
                </Button>
              </div>
              <Tabs>
                <Tabs.TabPane tab="DOWN" key="template-down">
                  <Form.Item
                    name="message_template_down"
                    label="Plantilla DOWN"
                  >
                    <Input.TextArea
                      rows={6}
                      placeholder={
                        "⚠️ DOWN: {{ monitor_name }} — {{ target }} — Error: {{ error_message }}"
                      }
                    />
                  </Form.Item>
                </Tabs.TabPane>
                <Tabs.TabPane tab="LATENCIA" key="template-latency">
                  <Form.Item
                    name="message_template_latency"
                    label="Plantilla LATENCIA"
                  >
                    <Input.TextArea
                      rows={6}
                      placeholder={
                        "⚠️ Latencia alta: {{ monitor_name }} — {{ response_time_ms }}ms (umbral: {{ latency_threshold_ms }}ms)"
                      }
                    />
                  </Form.Item>
                </Tabs.TabPane>
                <Tabs.TabPane tab="UP" key="template-up">
                  <Form.Item name="message_template_up" label="Plantilla UP">
                    <Input.TextArea
                      rows={6}
                      placeholder={
                        "✅ UP: {{ monitor_name }} — {{ target }} — {{ response_time_ms }}ms"
                      }
                    />
                  </Form.Item>
                </Tabs.TabPane>
                <Tabs.TabPane tab="EXPIRACIÓN" key="template-expiry">
                  <Form.Item
                    name="message_template_expiry"
                    label="Plantilla EXPIRACIÓN"
                  >
                    <Input.TextArea
                      rows={6}
                      placeholder={
                        "🟡 {{ monitor_name }} — {{ target }}\nCertificate expires in {{ days_left }} days (threshold: {{ expiry_threshold_days }} days)"
                      }
                    />
                  </Form.Item>
                </Tabs.TabPane>
              </Tabs>
            </Tabs.TabPane>
          </Tabs>
        </Form>
      </Modal>
    </div>
  );
}

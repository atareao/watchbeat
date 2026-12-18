//! Deterministic attribution of a check failure: target, or our own egress?
//!
//! Phase 3 of PLAN-002. A pure decision table (D5) combines the failure cause
//! (phase 2) with the health of our own connectivity (phase 3) and yields the
//! status that gets persisted and notified. `indeterminate` means "not
//! attributable to the target" and is **not** a failure (D7).
//!
//! Design: `openspec/changes/network-attribution/design.md` (D5, D7, D8).

use crate::checker::{status_for, FailureCause};
use crate::netcheck::NetworkHealth;

/// Status for a failure that cannot be attributed to the target.
pub const INDETERMINATE: &str = "indeterminate";

/// Check if a status code represents a server error (5xx) or client error (4xx).
/// Both prove we reached the target, so they are target failures.
fn is_http_target_failure(status_code: Option<u16>) -> bool {
    matches!(status_code, Some(400..=599))
}

/// The D5 truth table: `(cause, health, status_code) -> status`.
///
/// Pure: no I/O, no clock, no global state, no allocation.
pub fn classify(
    cause: Option<FailureCause>,
    health: NetworkHealth,
    status_code: Option<u16>,
) -> &'static str {
    let Some(cause) = cause else {
        // The check succeeded: no failure to attribute.
        // But if we have an HTTP status code in 4xx/5xx range, it's a target failure.
        if is_http_target_failure(status_code) {
            return "down";
        }
        return "up";
    };

    // A missing domain is a target configuration problem, whatever our egress
    // looks like: an unreachable network cannot make `NXDOMAIN` disappear.
    if cause == FailureCause::DnsNxdomain {
        return "down";
    }

    // HTTP 4xx/5xx are target failures regardless of network health.
    // We got a response from the target, so it's attributable.
    if is_http_target_failure(status_code) {
        return "down";
    }

    match health {
        // No information, or a healthy egress: the target owns the failure.
        NetworkHealth::Unknown | NetworkHealth::Healthy => status_for(Some(cause)),
        // Only the DNS family can be blamed on a degraded DNS path; anything
        // else (a refused connection, a bad status…) reached the target.
        NetworkHealth::DnsDegraded => match cause {
            FailureCause::DnsTimeout | FailureCause::DnsServfail => INDETERMINATE,
            _ => status_for(Some(cause)),
        },
        // Our egress is down: we cannot tell who failed.
        // EXCEPT for HTTP 4xx/5xx which we already handled above.
        NetworkHealth::Down => INDETERMINATE,
    }
}

/// Apply the truth table to a checker outcome.
///
/// Only a failure can become `indeterminate`: a successful check (`up`, or the
/// TLS checker's `warning`) keeps the status its checker reported. For a failure
/// **with** a cause the verdict is [`classify`]'s — the D5 table is the single
/// source of truth and is not duplicated here.
///
/// Unlike [`classify`], this entry point also attributes failures **without** a
/// cause (M1): a `ping` monitor fails with `cause = None`, yet during an outage
/// of our own egress that failure is just as unattributable as a DNS one.
pub fn attribute(
    status: &str,
    cause: Option<FailureCause>,
    health: NetworkHealth,
    status_code: Option<u16>,
) -> &str {
    // A successful result is never re-attributed: `warning` (expiring TLS
    // certificate) and `up` survive any network health.
    if status == "up" || status == "warning" {
        return status;
    }

    // A missing domain is a target configuration problem whatever our egress
    // looks like: an unreachable network cannot make `NXDOMAIN` disappear.
    if cause == Some(FailureCause::DnsNxdomain) {
        return "down";
    }

    // HTTP 4xx/5xx are target failures regardless of network health.
    if is_http_target_failure(status_code) {
        return "down";
    }

    match cause {
        // The table owns the verdict; no second copy of it lives here.
        Some(cause) => classify(Some(cause), health, status_code),
        // The table has no row without a cause: only our own egress being down
        // makes such a failure unattributable. A degraded DNS path without a DNS
        // cause still points at the target.
        None => match health {
            NetworkHealth::Down => INDETERMINATE,
            NetworkHealth::Unknown | NetworkHealth::Healthy | NetworkHealth::DnsDegraded => status,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netcheck::NetworkHealth::{DnsDegraded, Down, Healthy, Unknown};

    /// The full D5 truth table, row by row.
    #[test]
    fn classify_should_follow_the_truth_table_for_every_row() {
        let table: [(Option<FailureCause>, NetworkHealth, Option<u16>, &str); 28] = [
            // cause `None` (check OK) is `up` for every health.
            (None, Unknown, None, "up"),
            (None, Healthy, None, "up"),
            (None, DnsDegraded, None, "up"),
            (None, Down, None, "up"),
            // cause `None` with HTTP 4xx/5xx: target failure regardless of health.
            (None, Unknown, Some(404), "down"),
            (None, Healthy, Some(502), "down"),
            (None, DnsDegraded, Some(503), "down"),
            (None, Down, Some(504), "down"),
            // A missing domain is always the target's configuration.
            (Some(FailureCause::DnsNxdomain), Unknown, None, "down"),
            (Some(FailureCause::DnsNxdomain), Healthy, None, "down"),
            (Some(FailureCause::DnsNxdomain), DnsDegraded, None, "down"),
            (Some(FailureCause::DnsNxdomain), Down, None, "down"),
            // No network information: the base status.
            (Some(FailureCause::ConnectRefused), Unknown, None, "down"),
            (Some(FailureCause::DnsTimeout), Unknown, None, "error"),
            // Healthy egress: the base status.
            (Some(FailureCause::ConnectRefused), Healthy, None, "down"),
            (Some(FailureCause::DnsTimeout), Healthy, None, "error"),
            (Some(FailureCause::TlsError), Healthy, None, "down"),
            // Degraded DNS: only DNS failures are unattributable.
            (
                Some(FailureCause::DnsTimeout),
                DnsDegraded,
                None,
                INDETERMINATE,
            ),
            (
                Some(FailureCause::DnsServfail),
                DnsDegraded,
                None,
                INDETERMINATE,
            ),
            (
                Some(FailureCause::ConnectRefused),
                DnsDegraded,
                None,
                "down",
            ),
            (
                Some(FailureCause::ConnectTimeout),
                DnsDegraded,
                None,
                "error",
            ),
            (Some(FailureCause::TlsError), DnsDegraded, None, "down"),
            (Some(FailureCause::HttpStatus), DnsDegraded, None, "down"),
            (Some(FailureCause::BodyMismatch), DnsDegraded, None, "down"),
            (
                Some(FailureCause::NetworkUnreachable),
                DnsDegraded,
                None,
                "error",
            ),
            (Some(FailureCause::Other), DnsDegraded, None, "error"),
            // Egress down: nothing but a missing domain can be attributed.
            (
                Some(FailureCause::ConnectRefused),
                Down,
                None,
                INDETERMINATE,
            ),
            (Some(FailureCause::DnsTimeout), Down, None, INDETERMINATE),
        ];

        for (cause, health, status_code, expected) in table {
            assert_eq!(
                classify(cause, health, status_code),
                expected,
                "cause={cause:?} health={health:?} status_code={status_code:?}"
            );
        }
    }

    /// `indeterminate` is a status of its own: it is neither `down` nor `error`.
    #[test]
    fn indeterminate_should_be_neither_down_nor_error() {
        assert_ne!(INDETERMINATE, "down");
        assert_ne!(INDETERMINATE, "error");
        assert_ne!(
            classify(Some(FailureCause::DnsTimeout), DnsDegraded, None),
            "down"
        );
        assert_ne!(
            classify(Some(FailureCause::ConnectRefused), Down, None),
            "error"
        );
    }

    #[test]
    fn attribute_should_keep_a_successful_status_untouched() {
        assert_eq!(attribute("up", None, Down, None), "up");
        assert_eq!(attribute("warning", None, DnsDegraded, None), "warning");
    }

    #[test]
    fn attribute_should_keep_a_target_failure_on_its_base_status() {
        assert_eq!(
            attribute("down", Some(FailureCause::ConnectRefused), Healthy, None),
            "down"
        );
        assert_eq!(
            attribute("error", Some(FailureCause::DnsTimeout), Healthy, None),
            "error"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::DnsNxdomain), Down, None),
            "down"
        );
    }

    #[test]
    fn attribute_should_mark_an_unattributable_failure_as_indeterminate() {
        assert_eq!(
            attribute("error", Some(FailureCause::DnsTimeout), DnsDegraded, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::ConnectRefused), Down, None),
            INDETERMINATE
        );
    }

    /// Legacy checkers (and the characterization doubles) report a status
    /// without a cause; the table must not turn those into `up`.
    #[test]
    fn attribute_should_preserve_a_failure_without_cause() {
        assert_eq!(attribute("down", None, Healthy, None), "down");
        assert_eq!(attribute("error", None, Unknown, None), "error");
    }

    // ── M1: los fallos sin causa también se atribuyen (cubre `ping`) ──

    /// Scenario: fallo sin causa con la red caída es indeterminado.
    #[test]
    fn attribute_should_mark_a_causeless_failure_as_indeterminate_when_the_network_is_down() {
        assert_eq!(attribute("down", None, Down, None), INDETERMINATE);
    }

    /// Scenario: fallo sin causa con red sana se atribuye al target.
    #[test]
    fn attribute_should_keep_a_causeless_failure_when_the_network_is_healthy() {
        assert_eq!(attribute("down", None, Healthy, None), "down");
        assert_eq!(attribute("down", None, Unknown, None), "down");
    }

    /// A degraded DNS path alone is not enough: without a DNS cause the failure
    /// still belongs to the target.
    #[test]
    fn attribute_should_keep_a_causeless_failure_when_only_dns_is_degraded() {
        assert_eq!(attribute("down", None, DnsDegraded, None), "down");
    }

    /// Scenario: éxito sin causa no se altera.
    #[test]
    fn attribute_should_never_reattribute_a_successful_status() {
        assert_eq!(attribute("up", None, Down, None), "up");
        assert_eq!(attribute("warning", None, Down, None), "warning");
    }

    // ── HTTP 4xx/5xx are target failures regardless of network health ──

    #[test]
    fn attribute_should_treat_http_5xx_as_down_even_when_network_is_down() {
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(502)),
            "down"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(503)),
            "down"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(504)),
            "down"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(500)),
            "down"
        );
    }

    #[test]
    fn attribute_should_treat_http_4xx_as_down_even_when_network_is_down() {
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(400)),
            "down"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(404)),
            "down"
        );
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Down, Some(499)),
            "down"
        );
    }

    #[test]
    fn attribute_should_treat_http_5xx_as_down_even_when_network_is_dns_degraded() {
        assert_eq!(
            attribute(
                "down",
                Some(FailureCause::HttpStatus),
                DnsDegraded,
                Some(502)
            ),
            "down"
        );
        assert_eq!(
            attribute(
                "down",
                Some(FailureCause::HttpStatus),
                DnsDegraded,
                Some(503)
            ),
            "down"
        );
    }

    #[test]
    fn attribute_should_treat_http_5xx_as_down_even_when_network_is_unknown() {
        assert_eq!(
            attribute("down", Some(FailureCause::HttpStatus), Unknown, Some(502)),
            "down"
        );
    }

    #[test]
    fn attribute_should_treat_http_5xx_as_down_even_without_cause() {
        // Simulates a checker that returns status_code but no cause (legacy)
        assert_eq!(attribute("down", None, Down, Some(502)), "down");
        assert_eq!(attribute("down", None, Down, Some(503)), "down");
    }

    #[test]
    fn network_failures_still_indeterminate_when_network_is_down() {
        assert_eq!(
            attribute("down", Some(FailureCause::ConnectRefused), Down, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::ConnectTimeout), Down, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::NetworkUnreachable), Down, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::DnsTimeout), Down, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::DnsServfail), Down, None),
            INDETERMINATE
        );
        assert_eq!(
            attribute("down", Some(FailureCause::TlsError), Down, None),
            INDETERMINATE
        );
    }

    // ── N2: `attribute` no duplica la tabla D5, delega en `classify` ──

    /// Every cause of the taxonomy, so the table-driven test below cannot silently
    /// skip a variant.
    const ALL_CAUSES: [FailureCause; 10] = [
        FailureCause::DnsNxdomain,
        FailureCause::DnsTimeout,
        FailureCause::DnsServfail,
        FailureCause::ConnectRefused,
        FailureCause::ConnectTimeout,
        FailureCause::NetworkUnreachable,
        FailureCause::TlsError,
        FailureCause::HttpStatus,
        FailureCause::BodyMismatch,
        FailureCause::Other,
    ];

    /// For `Some(cause)` the verdict is the D5 table's, for every combination of
    /// cause and health. `attribute` must not keep a second copy of the table: the
    /// equivalence with `classify` is checked even against a `status` that drifts
    /// from the canonical `status_for(cause)`, which is what makes the drift
    /// observable instead of silent.
    #[test]
    fn attribute_should_delegate_to_classify_for_every_cause_and_health() {
        let healths = [Unknown, Healthy, DnsDegraded, Down];

        for cause in ALL_CAUSES {
            let canonical = status_for(Some(cause));
            for health in healths {
                // Test without status_code (legacy behavior for non-HTTP failures)
                let expected = classify(Some(cause), health, None);
                assert_eq!(
                    attribute(canonical, Some(cause), health, None),
                    expected,
                    "canonical status drifted: cause={cause:?} health={health:?}"
                );
                assert_eq!(
                    attribute("bogus", Some(cause), health, None),
                    expected,
                    "the table must be the single source of truth: \
                     cause={cause:?} health={health:?}"
                );
            }
        }
    }

    /// The `cause = None` rows (legacy checkers, `ping`): only a down egress makes
    /// the failure unattributable, and a success is never re-attributed.
    #[test]
    fn attribute_should_handle_every_health_without_a_cause() {
        for health in [Unknown, Healthy, DnsDegraded] {
            assert_eq!(
                attribute("down", None, health, None),
                "down",
                "without a cause only a down egress is unattributable: {health:?}"
            );
            assert_eq!(
                attribute("error", None, health, None),
                "error",
                "{health:?}"
            );
        }
        assert_eq!(attribute("down", None, Down, None), INDETERMINATE);

        for health in [Unknown, Healthy, DnsDegraded, Down] {
            assert_eq!(attribute("up", None, health, None), "up", "{health:?}");
            assert_eq!(
                attribute("warning", None, health, None),
                "warning",
                "{health:?}"
            );
        }
    }
}

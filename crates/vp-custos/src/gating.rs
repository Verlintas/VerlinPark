//! Pure CUSTOS Observer/Advanced gate.
//!
//! The decision matrix is defined once in `vp-protocol::custos`; this module
//! re-exports it for the CUSTOS binary and keeps the crate-level API stable.
//! This module does not mutate state or enforce by itself. Daemon/UI callers
//! use the deterministic decision to block or acknowledge risky work.

pub use vp_protocol::custos::{evaluate, evaluate_plan};

#[cfg(test)]
mod tests {
    use super::*;
    use vp_protocol::custos::{
        CustosGateDecision, CustosGateReason, CustosTier, ProjectCustosPolicy,
    };

    fn policy() -> ProjectCustosPolicy {
        ProjectCustosPolicy::default()
    }

    #[test]
    fn advanced_allows_all_risk_reasons() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
            CustosGateReason::HighValueProject,
        ] {
            let gate = evaluate(CustosTier::Advanced, &policy(), reason);
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn observer_requires_advanced_for_high_value_even_with_ack() {
        let mut policy = policy();
        policy.high_value = true;
        policy.observer_unattended_ack = true;
        let gate = evaluate(
            CustosTier::Observer,
            &policy,
            CustosGateReason::HighValueProject,
        );
        assert_eq!(gate.decision, CustosGateDecision::RequireAdvanced);
        assert!(!gate.allowed());
    }

    #[test]
    fn observer_requires_ack_for_risky_work_then_allows_it() {
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(CustosTier::Observer, &policy(), reason);
            assert_eq!(
                gate.decision,
                CustosGateDecision::RequireObserverAcknowledgement,
                "{reason:?}"
            );
            assert!(!gate.allowed());
        }

        let mut acknowledged = policy();
        acknowledged.observer_unattended_ack = true;
        for reason in [
            CustosGateReason::Unattended,
            CustosGateReason::SchedulerAutoDispatch,
            CustosGateReason::LargePlan,
        ] {
            let gate = evaluate(CustosTier::Observer, &acknowledged, reason);
            assert!(gate.allowed(), "{reason:?}: {gate:?}");
        }
    }

    #[test]
    fn plan_threshold_is_strictly_greater_than() {
        let policy = policy(); // threshold 25
        assert!(evaluate_plan(CustosTier::Observer, &policy, 25).is_none());
        let gate = evaluate_plan(CustosTier::Observer, &policy, 26).unwrap();
        assert_eq!(
            gate.decision,
            CustosGateDecision::RequireObserverAcknowledgement
        );
    }
}

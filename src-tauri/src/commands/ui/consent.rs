use super::*;

const ADMIN_CONSENT_DURATION: Duration = Duration::from_millis(3000);

#[derive(Debug)]
struct PendingAdminConsent {
    challenge_id: String,
    not_before: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminConsentChallenge {
    challenge_id: String,
    not_before_unix_ms: u64,
}

#[derive(Debug, Default)]
struct AdminConsentGate {
    pending: Option<PendingAdminConsent>,
    confirmed: bool,
}

impl AdminConsentGate {
    fn begin_at(&mut self, challenge_id: &str, now: Instant) {
        self.pending = Some(PendingAdminConsent {
            challenge_id: challenge_id.to_string(),
            not_before: now + ADMIN_CONSENT_DURATION,
        });
        self.confirmed = false;
    }

    fn cancel(&mut self, challenge_id: &str) -> bool {
        let matches = self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.challenge_id == challenge_id);
        if matches {
            self.pending = None;
            self.confirmed = false;
        }
        matches
    }

    fn confirm_at(&mut self, challenge_id: &str, now: Instant) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        if pending.challenge_id != challenge_id || now < pending.not_before {
            return false;
        }
        self.pending = None;
        self.confirmed = true;
        true
    }

    fn consume_confirmed(&mut self) -> bool {
        std::mem::take(&mut self.confirmed)
    }

    fn reset(&mut self) {
        self.pending = None;
        self.confirmed = false;
    }
}

fn valid_admin_consent_challenge_id(challenge_id: &str) -> bool {
    (16..=64).contains(&challenge_id.len())
        && challenge_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn admin_consent_gate() -> &'static Mutex<AdminConsentGate> {
    static GATE: OnceLock<Mutex<AdminConsentGate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(AdminConsentGate::default()))
}

pub(super) fn begin_admin_consent_challenge(challenge_id: &str) -> UiResult<AdminConsentChallenge> {
    if !valid_admin_consent_challenge_id(challenge_id) {
        return Err(UiError::from("管理员确认标识无效"));
    }
    admin_consent_gate()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .begin_at(challenge_id, Instant::now());
    Ok(AdminConsentChallenge {
        challenge_id: challenge_id.to_string(),
        not_before_unix_ms: unix_millis().saturating_add(ADMIN_CONSENT_DURATION.as_millis() as u64),
    })
}

pub(super) fn cancel_admin_consent_challenge(challenge_id: &str) -> UiResult<()> {
    if !valid_admin_consent_challenge_id(challenge_id) {
        return Err(UiError::from("管理员确认标识无效"));
    }
    admin_consent_gate()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .cancel(challenge_id);
    Ok(())
}

pub(super) fn confirm_admin_consent_challenge(challenge_id: &str) -> UiResult<()> {
    if !valid_admin_consent_challenge_id(challenge_id) {
        return Err(UiError::from("管理员确认标识无效"));
    }
    let confirmed = admin_consent_gate()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .confirm_at(challenge_id, Instant::now());
    if confirmed {
        Ok(())
    } else {
        Err(UiError::from("管理员确认无效或尚未完成"))
    }
}

pub(super) fn consume_confirmed_admin_consent() -> bool {
    admin_consent_gate()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .consume_confirmed()
}

pub(super) fn reset_admin_consent() {
    admin_consent_gate()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .reset();
}
fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_consent_gate_rejects_early_and_consumes_exact_boundary() {
        let start = Instant::now();
        let mut gate = AdminConsentGate::default();
        gate.begin_at("challenge-a-0001", start);
        assert!(!gate.confirm_at(
            "challenge-a-0001",
            start + ADMIN_CONSENT_DURATION - Duration::from_millis(1)
        ));
        assert!(gate.confirm_at("challenge-a-0001", start + ADMIN_CONSENT_DURATION));
        assert!(gate.consume_confirmed());
        assert!(!gate.consume_confirmed());
    }

    #[test]
    fn admin_consent_gate_fresh_begin_resets_full_deadline() {
        let start = Instant::now();
        let mut gate = AdminConsentGate::default();
        gate.begin_at("challenge-a-0001", start);
        let restarted_at = start + Duration::from_millis(500);
        gate.begin_at("challenge-b-0002", restarted_at);
        assert!(!gate.confirm_at(
            "challenge-b-0002",
            restarted_at + ADMIN_CONSENT_DURATION - Duration::from_millis(1)
        ));
        assert!(gate.confirm_at("challenge-b-0002", restarted_at + ADMIN_CONSENT_DURATION));
        assert!(gate.consume_confirmed());
    }

    #[test]
    fn admin_consent_gate_stale_identity_cannot_confirm_or_cancel_newer_challenge() {
        let start = Instant::now();
        let mut gate = AdminConsentGate::default();
        gate.begin_at("challenge-a-0001", start);
        gate.begin_at("challenge-b-0002", start + Duration::from_millis(500));
        let ready = start + Duration::from_millis(500) + ADMIN_CONSENT_DURATION;
        assert!(!gate.confirm_at("challenge-a-0001", ready));
        assert!(!gate.cancel("challenge-a-0001"));
        assert!(!gate.consume_confirmed());
        assert!(gate.confirm_at("challenge-b-0002", ready));
        assert!(gate.consume_confirmed());
        assert!(!gate.confirm_at("challenge-b-0002", ready));
    }

    #[test]
    fn admin_consent_gate_matching_cancel_invalidates_challenge() {
        let start = Instant::now();
        let mut gate = AdminConsentGate::default();
        gate.begin_at("challenge-a-0001", start);
        assert!(gate.cancel("challenge-a-0001"));
        assert!(!gate.confirm_at("challenge-a-0001", start + ADMIN_CONSENT_DURATION));
        assert!(!gate.consume_confirmed());
    }
}

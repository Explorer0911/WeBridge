//! Passive per-runtime evidence. No network probes, credentials, request bodies,
 //! caller IDs or raw error messages are retained here.
use serde::Serialize;
use std::sync::{Arc, Mutex};
use super::oauth::now_unix_ms;

#[derive(Clone, Default, Serialize)]
pub(crate) struct Observations {
    pub(crate) authenticated_requests: u64,
    pub(crate) last_authenticated_ms: Option<u64>,
    pub(crate) last_session_ms: Option<u64>,
    pub(crate) last_catalog_ms: Option<u64>,
    pub(crate) last_tool_response_ms: Option<u64>,
    pub(crate) last_tool_success_ms: Option<u64>,
    pub(crate) tool_successes: u64,
    pub(crate) tool_errors: u64,
    pub(crate) consecutive_tool_errors: u64,
    pub(crate) rejected_requests: u64,
    pub(crate) consecutive_rejections: u64,
    pub(crate) last_rejection_ms: Option<u64>,
    pub(crate) last_rejection: Option<&'static str>,
}

pub(crate) type Evidence = Arc<Mutex<Observations>>;

impl Observations {
    pub(crate) fn authenticated(&mut self) {
        self.authenticated_requests=self.authenticated_requests.saturating_add(1);
        self.last_authenticated_ms=Some(now_unix_ms());
    }

    pub(crate) fn valid_session(&mut self) {
        self.last_session_ms=Some(now_unix_ms());
        self.consecutive_rejections=0;
    }

    pub(crate) fn catalog(&mut self) {
        self.last_catalog_ms=Some(now_unix_ms());
    }

    pub(crate) fn tool_response(&mut self, error:bool) {
        let now=now_unix_ms();
        self.last_tool_response_ms=Some(now);
        if error {
            self.tool_errors=self.tool_errors.saturating_add(1);
            self.consecutive_tool_errors=self.consecutive_tool_errors.saturating_add(1);
        } else {
            self.tool_successes=self.tool_successes.saturating_add(1);
            self.last_tool_success_ms=Some(now);
            self.consecutive_tool_errors=0;
        }
    }

    pub(crate) fn reject(&mut self, reason:&'static str) {
        self.rejected_requests=self.rejected_requests.saturating_add(1);
        self.consecutive_rejections=self.consecutive_rejections.saturating_add(1);
        self.last_rejection_ms=Some(now_unix_ms());
        self.last_rejection=Some(reason);
    }
}

pub(crate) fn update(evidence:&Evidence, f:impl FnOnce(&mut Observations)) {
    if let Ok(mut state)=evidence.lock() { f(&mut state); }
}

pub(crate) fn snapshot(evidence:&Evidence)->Observations {
    evidence.lock().map(|state|state.clone()).unwrap_or_default()
}

#[derive(Serialize)]
pub(crate) struct DiagnosticSnapshot {
    pub(crate) listener: &'static str,
    pub(crate) transport: &'static str,
    pub(crate) client: &'static str,
    pub(crate) session: &'static str,
    pub(crate) tool: &'static str,
    pub(crate) stored_sessions: usize,
    pub(crate) observations: Observations,
    pub(crate) control_plane: Option<super::openai_tunnel::ControlPlaneEvidence>,
}

impl DiagnosticSnapshot {
    pub(crate) fn project(listener:&'static str, transport:&'static str, stored_sessions:usize, observations:Observations)->Self {
        // Historical evidence is deliberately not a heartbeat. Never assert a
        // platform is still connected just because a stored session exists.
        let running=listener=="listening";
        let client=if !running {"unavailable"} else if observations.last_session_ms.is_some() {"session_observed"}
            else if observations.last_authenticated_ms.is_some() {"authenticated_only"} else {"not_observed"};
        let session=if !running {"unavailable"} else if stored_sessions==0 {"none"}
            else if observations.last_session_ms.is_some() {"observed"} else {"restored_unverified"};
        let tool=if !running {"unavailable"} else if observations.consecutive_tool_errors>0 {"error"}
            else if observations.last_tool_success_ms.is_some() {"responded"} else {"not_observed"};
        Self{listener,transport,client,session,tool,stored_sessions,observations,control_plane:None}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e4_projection_does_not_confuse_readiness_with_client_evidence() {
        let ready=DiagnosticSnapshot::project("listening","ready",3,Observations::default());
        assert_eq!(ready.client,"not_observed");
        assert_eq!(ready.session,"restored_unverified");
        assert_eq!(ready.tool,"not_observed");
        let mut evidence=Observations::default();
        evidence.authenticated();
        evidence.reject("session_not_found");
        let state=DiagnosticSnapshot::project("listening","ready",3,evidence.clone());
        assert_eq!(state.client,"authenticated_only");
        evidence.valid_session();
        evidence.catalog();
        evidence.tool_response(true);
        evidence.tool_response(true);
        assert_eq!(evidence.consecutive_tool_errors,2);
        assert_eq!(evidence.consecutive_rejections,0);
        evidence.tool_response(false);
        let state=DiagnosticSnapshot::project("listening","reconnecting",3,evidence);
        assert_eq!(state.transport,"reconnecting");
        assert_eq!(state.client,"session_observed");
        assert_eq!(state.tool,"responded");
        assert_eq!(state.observations.tool_errors,2);
        assert_eq!(state.observations.consecutive_tool_errors,0);
    }
}

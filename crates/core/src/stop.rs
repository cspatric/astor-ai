//! Stopping work that is under way, and knowing why.

use std::sync::{Arc, OnceLock};

use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The user asked for it.
    User,
    /// This process is ending, and nobody is there to go on with the work.
    Shutdown,
    /// This process is ending, and another worker will go on from what is saved.
    HandedOver,
    /// Another worker has the work already.
    Superseded,
}

#[derive(Debug, Clone, Default)]
pub struct Stop {
    reason: Arc<OnceLock<Reason>>,
    token: CancellationToken,
}

impl Stop {
    /// Only the first reason counts.
    pub fn now(&self, reason: Reason) {
        let _ = self.reason.set(reason);
        self.token.cancel();
    }

    pub fn reason(&self) -> Option<Reason> {
        self.reason.get().copied()
    }

    /// Whether what comes next is up to another worker. From then on, writing
    /// anything would only confuse them.
    pub fn is_out_of_hands(&self) -> bool {
        matches!(self.reason(), Some(Reason::HandedOver | Reason::Superseded))
    }

    pub fn token(&self) -> &CancellationToken {
        &self.token
    }
}

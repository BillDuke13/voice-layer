//! Broadcast event bus powering `GET /v1/events/stream`.

use tokio::sync::broadcast;
use voicelayer_core::{DaemonEvent, EventEnvelope};

/// Multi-subscriber real-time event bus for audio telemetry, transcripts, tokens, and downloads.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<EventEnvelope>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(512)
    }
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(64));
        Self { tx }
    }

    pub fn publish(&self, event: DaemonEvent) {
        let _ = self.tx.send(EventEnvelope::new(event));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EventEnvelope> {
        self.tx.subscribe()
    }
}

//! Append-only event log and the non-blocking subscription the UI listens to.
use super::engine::Event;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stored {
    pub seq: u64,
    pub run: String,
    pub event: Event,
}

/// Where events are kept. `append` returns `None` when the event requests an
/// intent whose key is already recorded: that action is never repeated.
pub trait EventLog {
    fn append(&self, run: &str, event: &Event) -> Result<Option<u64>, String>;
    fn load(&self, run: &str) -> Result<Vec<Stored>, String>;
}
impl<T: EventLog + ?Sized> EventLog for &T {
    fn append(&self, run: &str, event: &Event) -> Result<Option<u64>, String> {
        (**self).append(run, event)
    }
    fn load(&self, run: &str) -> Result<Vec<Stored>, String> {
        (**self).load(run)
    }
}

/// In-memory log for tests and runs that are not persisted.
#[derive(Default)]
pub struct MemoryLog {
    events: RefCell<Vec<Stored>>,
    intents: RefCell<BTreeSet<(String, String)>>,
}
impl EventLog for MemoryLog {
    fn append(&self, run: &str, event: &Event) -> Result<Option<u64>, String> {
        if let Event::IntentRequested { key, .. } = event {
            if !self.intents.borrow_mut().insert((run.into(), key.clone())) {
                return Ok(None);
            }
        }
        let mut events = self.events.borrow_mut();
        let seq = events.len() as u64 + 1;
        events.push(Stored {
            seq,
            run: run.into(),
            event: event.clone(),
        });
        Ok(Some(seq))
    }
    fn load(&self, run: &str) -> Result<Vec<Stored>, String> {
        Ok(self
            .events
            .borrow()
            .iter()
            .filter(|e| e.run == run)
            .cloned()
            .collect())
    }
}

/// Fan-out of appended events. Publishing never blocks: channels are
/// unbounded and closed subscribers are dropped.
#[derive(Clone, Default)]
pub struct Bus {
    subscribers: Arc<Mutex<Vec<async_channel::Sender<Stored>>>>,
}
impl Bus {
    pub fn subscribe(&self) -> async_channel::Receiver<Stored> {
        let (tx, rx) = async_channel::unbounded();
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push(tx);
        }
        rx
    }
    pub fn publish(&self, event: &Stored) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|tx| tx.try_send(event.clone()).is_ok());
        }
    }
}

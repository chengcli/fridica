//! Test-only, single-writer traces. Record at committed transaction boundaries
//! and adapter barriers, never from inside a speculative write transaction.
use serde_json::{json, Value};

pub struct Trace {
    case: &'static str,
    object: &'static str,
    events: Vec<Value>,
}

impl Trace {
    pub fn new(case: &'static str, object: &'static str) -> Self {
        Self {
            case,
            object,
            events: Vec::new(),
        }
    }

    pub fn record(
        &mut self,
        action: &'static str,
        command: u64,
        revision: u64,
        outcome: &'static str,
        state: Value,
    ) {
        let seq = self.events.len();
        let id = |n| format!("{}/{n}", self.case);
        // The fixtures serialize events. Command slots also link a delayed
        // result back to its request across intervening control operations.
        self.events.push(json!({
            "id": id(seq), "seq": seq, "object": self.object,
            "cause": seq.checked_sub(1).map(id), "command": command,
            "revision": revision, "action": action, "outcome": outcome,
            "state": state,
        }));
    }

    pub fn emit(&self) {
        let trace = json!({"version": 1, "case": self.case, "events": self.events});
        println!("COORDINATION_TRACE {trace}");
    }
}

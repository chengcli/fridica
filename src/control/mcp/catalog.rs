use super::Route;
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::{json, Value};

fn route(
    name: &str,
    description: &'static str,
    method: &'static str,
    path: &'static str,
    fields: Value,
    required: &[&str],
) -> Route {
    let schema = json!({"type":"object","properties":fields,"required":required,"additionalProperties":false});
    let tool = Tool::new(
        format!("fridica_{name}"),
        description,
        schema.as_object().unwrap().clone(),
    )
    .with_annotations(
        ToolAnnotations::new()
            .read_only(method == "GET")
            .destructive(method != "GET"),
    );
    Route { tool, method, path }
}

pub(super) fn routes(read_only: bool) -> Vec<Route> {
    let text = json!({"type":"string"});
    let limit = json!({"type":"integer","minimum":1,"maximum":1000});
    let counter = json!({"type":"integer","minimum":0});
    let number = json!({"type":"number"});
    let thread = json!({"type":"string","description":"Full thread ID or #channel:timestamp"});
    let client = json!({"type":"string","description":"Stable retry key, 8–80 ASCII letters, digits or hyphens"});
    let mut all = vec![
        route(
            "status", "Show daemon, Slack, queue and approval status.",
            "GET", "/status",
            json!({}),
            &[],
        ),
        route(
            "config", "Read live parent settings, limits and attention policy.",
            "GET", "/config",
            json!({}),
            &[],
        ),
        route(
            "machines", "Show machines, workspaces and capacity.",
            "GET", "/machines",
            json!({}),
            &[],
        ),
        route(
            "threads", "List threads, optionally filtered by comma-separated controls.",
            "GET", "/threads",
            json!({"limit":limit,"control":text}),
            &[],
        ),
        route(
            "thread", "Read one thread with messages, notes, pinned memory, jobs and workers.",
            "GET", "/threads/:thread",
            json!({"thread":thread,"limit":limit}),
            &["thread"],
        ),
        route(
            "attention", "List threads needing attention.",
            "GET", "/attention/threads",
            json!({}),
            &[],
        ),
        route(
            "workers", "List workers, optionally filtered by comma-separated statuses.",
            "GET", "/workers",
            json!({"limit":limit,"status":text}),
            &[],
        ),
        route(
            "jobs", "List active jobs or include completed jobs with status all.",
            "GET", "/jobs",
            json!({"limit":limit,"status":{"type":"string","enum":["active","all"]}}),
            &[],
        ),
        route(
            "activity", "Read recent daemon activity.",
            "GET", "/activity",
            json!({"limit":limit}),
            &[],
        ),
        route(
            "approvals", "List approvals by comma-separated status. Defaults to pending.",
            "GET", "/approvals",
            json!({"limit":limit,"status":text}),
            &[],
        ),
        route(
            "outbox", "List Slack posts by comma-separated state. Defaults to failed and ambiguous.",
            "GET", "/outbox",
            json!({"limit":limit,"state":text}),
            &[],
        ),
        route(
            "obligations", "List tracked obligations.",
            "GET", "/obligations",
            json!({"limit":limit}),
            &[],
        ),
        route(
            "events", "Read one event page after a cursor. Omit after to get the current cursor. Continue with next.",
            "GET", "/events",
            json!({"after":counter,"limit":limit}),
            &[],
        ),
        route(
            "files", "List Slack files in a thread.",
            "GET", "/files",
            json!({"thread":thread}),
            &["thread"],
        ),
        route(
            "get_file", "Read a Slack text file up to 64 KiB as hex with its SHA-256.",
            "GET", "/files/:file",
            json!({"file":text}),
            &["file"],
        ),
        route(
            "search_archive", "Search weekly thread archives for text (up to 200 bytes).",
            "GET", "/archive/search",
            json!({"query":text,"limit":limit}),
            &["query"],
        ),
    ];
    if read_only {
        return all;
    }

    for (name, description, path) in [
        (
            "resume_thread",
            "Resume a paused thread.",
            "/threads/:thread/resume",
        ),
        (
            "retry_thread",
            "Retry failed work in a thread.",
            "/threads/:thread/retry",
        ),
        (
            "close_thread",
            "Close the thread and stop active work.",
            "/threads/:thread/close",
        ),
        (
            "archive_thread",
            "Archive the thread.",
            "/threads/:thread/archive",
        ),
        (
            "restore_thread",
            "Restore a thread to active use.",
            "/threads/:thread/restore",
        ),
        (
            "clean_thread",
            "Clear the thread working context.",
            "/threads/:thread/clean",
        ),
    ] {
        all.push(route(
            name,
            description,
            "POST",
            path,
            json!({"thread":thread}),
            &["thread"],
        ));
    }
    let meta = |kinds: &[&str]| {
        json!({"type":"object","required":["kind"],"additionalProperties":false,
        "properties":{"kind":{"type":"string","enum":kinds},"status":{"type":"string","enum":["complete","waiting","blocked"]}}})
    };
    all.extend([
        route(
            "pause_thread", "Pause a thread with an optional reason.",
            "POST", "/threads/:thread/pause",
            json!({"thread":thread,"reason":text}),
            &["thread"],
        ),
        route(
            "set_driver", "Choose who drives the thread.",
            "POST", "/threads/:thread/driver",
            json!({"thread":thread,"driver":{"type":"string","enum":["parent","external"]}}),
            &["thread","driver"],
        ),
        route(
            "instruct_thread", "Queue an owner instruction in one thread.",
            "POST", "/threads/:thread/instruct",
            json!({"thread":thread,"text":text,"client_id":client}),
            &["thread","text","client_id"],
        ),
        route(
            "instruct_channel", "Queue an owner instruction in a channel’s latest thread.",
            "POST", "/channels/:channel/instruct",
            json!({"channel":text,"text":text,"client_id":client}),
            &["channel","text","client_id"],
        ),
        route(
            "set_notes", "Replace owner notes. Set expected to require a matching revision.",
            "POST", "/threads/:thread/notes",
            json!({"thread":thread,"data":{"type":"object"},"expected":counter}),
            &["thread","data"],
        ),
        route(
            "set_memory", "Record, update or retire entries in a thread's pinned ledger (standing requests, owner rulings, commitments).",
            "POST", "/threads/:thread/memory",
            json!({"thread":thread,
                "upsert":{"type":"array","items":{"type":"object","properties":{
                    "key":text,"kind":{"type":"string","enum":["request","ruling","commitment"]},
                    "text":text,"status":{"type":"string","enum":["open","done"]},
                    "source_ts":text,"refs":{"type":"array","items":text}},
                    "required":["key","text"],"additionalProperties":false}},
                "retire":{"type":"array","items":text}}),
            &["thread"],
        ),
        route(
            "delegate", "Queue a worker job in an externally driven thread.",
            "POST", "/threads/:thread/delegate",
            json!({
                "thread":thread,"brief":text,"role":text,
                "context":{"type":"string","enum":["fresh","fork"]},
                "worker_id":text,"ephemeral":{"type":"boolean"},
                "backend":text,"deliverable":text,"tags":{"type":"array","items":text}
            }),
            &["thread","brief"],
        ),
        route(
            "post_thread", "Publish an external driver’s Slack thread response.",
            "POST", "/threads/:thread/post",
            json!({"thread":thread,"text":text,"details":text,"meta":meta(&["report","study_claim","study_result","study_root"]),"client_id":client}),
            &["thread","text","meta"],
        ),
        route(
            "post_channel", "Publish a new study root in a Slack channel.",
            "POST", "/channels/:channel/post",
            json!({"channel":text,"text":text,"meta":meta(&["study_root"]),"client_id":client}),
            &["channel","text","meta"],
        ),
        route(
            "stop_thread_worker", "Stop or interrupt a worker after checking its thread.",
            "POST", "/threads/:thread/workers/:worker/stop",
            json!({"thread":thread,"worker":text,"mode":{"type":"string","enum":["stop","interrupt"]}}),
            &["thread","worker"],
        ),
        route(
            "stop_worker", "Stop a worker.",
            "POST", "/workers/:worker/stop",
            json!({"worker":text}),
            &["worker"],
        ),
        route(
            "interrupt_worker", "Interrupt the current worker job.",
            "POST", "/workers/:worker/interrupt",
            json!({"worker":text}),
            &["worker"],
        ),
        route(
            "decide_approval", "Grant a pending approval once or for the session, or deny it.",
            "POST", "/approvals/:id",
            json!({"id":text,"decision":{"type":"string","enum":["once","session","deny"]}}),
            &["id","decision"],
        ),
        route(
            "retry_outbox", "Retry a Slack delivery. An ambiguous delivery may already have posted.",
            "POST", "/outbox/:id/retry",
            json!({"id":{"type":"integer","minimum":1}}),
            &["id"],
        ),
        route(
            "close_obligation", "Close an obligation with an owner reason.",
            "POST", "/obligations/:id/close",
            json!({"id":text,"reason":text}),
            &["id","reason"],
        ),
        route(
            "backfill_obligations", "Preview mentions between Unix timestamps. To apply, set apply and supply client_id.",
            "POST", "/obligations/backfill",
            json!({"since":number,"until":number,"apply":{"type":"boolean"},"client_id":client}),
            &["since","until"],
        ),
        route(
            "restore_archive", "Bring a thread from weekly archives back to live state using its full ID.",
            "POST", "/archive/restore",
            json!({"thread":text}),
            &["thread"],
        ),
        route(
            "update_parent", "Change live parent model settings.",
            "PATCH", "/config/parent",
            json!({"backend":text,"model":text,"triage_model":text,"reasoning_effort":text}),
            &[],
        ),
        route(
            "update_limits", "Change delegation and worker limits. Times are in seconds.",
            "PATCH", "/config/limits",
            json!({"max_delegations_per_turn":counter,"max_workers_per_thread":counter,"max_jobs":counter,"job_timeout":number,"worker_idle":number}),
            &[],
        ),
    ]);
    all
}

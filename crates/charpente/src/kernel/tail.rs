//! The event-sink seam (realtime T4; DESIGN §6, spec docs/superpowers/specs/
//! 2026-07-14-realtime-design.md §3) plus the Tail registry itself
//! (realtime T5): registration's delivery half — the bounded unit that
//! reads new events off the store and pushes matching frames into a
//! subscriber's sink, floor-checked first so a tail that fell behind
//! retention gets one terminal frame instead of silently replaying gone
//! history. `Kernel` (kernel/mod.rs) owns registration (validation, the
//! ready-set gate, round-robin scheduling); this file owns what happens
//! once a tail is scheduled.

use std::io;
use std::sync::{Arc, Mutex};

use charpente_core::db::Db;
use charpente_core::event::EventRow;
use charpente_core::table::View;

use crate::http::Subscription;

/// Rows read (and filtered) per `deliver_unit` call — the bound that keeps
/// one Tail service a unit of work the kernel's same-shape rule can account
/// for, the same role `TAIL_BATCH_EVENTS`'s peers (job/cron ticks) play.
pub const TAIL_BATCH_EVENTS: usize = 64;

/// The terminal frame a tail gets instead of a decode when a stored event's
/// recorded shape is not the subscribed type's (payload-shapes spec §3). It
/// carries the foreign row's own `id.seq`, so a client that ignores it and
/// reconnects with that cursor meets `validate_subscribe`'s named 409 rather
/// than resuming past an event it never received.
pub const RESHAPED_FRAME: &str = "charpente.reshaped";

/// The terminal frame for an event this node holds but cannot render: its
/// bytes are corrupt, or its payload does not encode as JSON (payload-shapes
/// spec §3). It fails this tail and never the node. The wire form carries no
/// `id:` line (serve.rs `encode_frame`), so the client's cursor does not
/// advance past the event and every reconnect fails at the same row.
pub const ERROR_FRAME: &str = "charpente.error";

/// What a sink reports back from one `send` attempt.
pub enum SinkStatus {
    /// Delivered (buffered, in the prod channel's case).
    Ok,
    /// The sink has no room right now — kernel policy (T5) is to drop the
    /// tail: a slow consumer costs its own connection, never kernel
    /// progress.
    Full,
    /// The consumer is gone.
    Closed,
}

/// One event, wire-shaped for delivery: `id`/`seq` are the resume cursor's
/// two halves (DESIGN §6 — the seq half is what turns a cross-timeline
/// replay into a named divergence error instead of silent misattribution),
/// `name` is the subscribed event's `Event::NAME`, `json` is the already-
/// encoded payload (`SubEntry::encode_json`, `crate::http::Subscription`).
/// That holds for every frame EXCEPT `ERROR_FRAME`: its wire form carries no
/// `id:` line at all (`serve.rs::encode_frame`), so `id` there names the
/// failing row instead of a resumable cursor position, and `seq` is 0 in the
/// envelope-corruption arm below (there is no row to read one from).
/// Clone is load-bearing: the prod sink's `try_send` takes an owned frame.
#[derive(Clone, Debug)]
pub struct EventFrame {
    pub id: u64,
    pub seq: u64,
    pub name: &'static str,
    pub json: String,
}

/// Driver-supplied delivery target for one subscription's frames. `&mut
/// self` (not spec §3's sketched `&self`) because every real sink — the
/// prod bounded channel, the sim recording buffer — needs a mutable handle
/// to push into; the brief's exact shape governs over the earlier sketch.
pub trait EventSink: Send {
    fn send(&mut self, frame: &EventFrame) -> SinkStatus;
}

/// One live subscription: what it wants (`sub`), where its frames go
/// (`sink`), and how far it has been delivered (`next_id` — the next event
/// id it has not yet seen; the Ready::Tail gate is `next_id <
/// next_event_id`).
pub struct Tail {
    pub sub: Subscription,
    pub sink: Box<dyn EventSink>,
    pub next_id: u64,
}

/// One bounded unit: read up to `TAIL_BATCH_EVENTS` rows from `next_id`,
/// filter (`Subscription::admits`: a name it carries, its tenancy, its key),
/// push. Returns whether the tail survives. The floor check runs
/// FIRST: a tail that fell behind retention gets the terminal gap frame and
/// dies — deterministic, part of the unit, independent of whatever the sink
/// reports for that final send (the tail is dying either way, so the send's
/// own `SinkStatus` is not acted on). A row whose recorded shape is not the
/// matching entry's is the other terminal case: the tail gets the terminal
/// `charpente.reshaped` frame instead of a decode, and dies the same way
/// (payload-shapes spec §3). Returns `Err` only for the platform's own store
/// failures; nothing a subscriber can reach stops the node.
pub fn deliver_unit(tail: &mut Tail, db: &Db) -> io::Result<bool> {
    let floor = db.event_floor()?;
    if tail.next_id < floor {
        let gap = EventFrame {
            id: tail.next_id,
            seq: 0,
            name: "charpente.gap",
            json: format!(
                "{{\"floor\":{floor},\"tail\":{},\"fix\":\"reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently\"}}",
                tail.next_id
            ),
        };
        let _ = tail.sink.send(&gap);
        return Ok(false);
    }
    let rows: Vec<EventRow> = match db.snapshot()?.scan_from(tail.next_id, TAIL_BATCH_EVENTS) {
        Ok(rows) => rows,
        // A stored row `EventRow` cannot decode is corrupt bytes, which
        // subscribers can reach but did not cause: it fails this tail, never
        // the node (spec amendment A11). `InvalidData` is exactly the codec's
        // kind; redb's own failures are `Other` and still bubble, because a
        // failing store is the platform's to stop on.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            let error = format!(
                "event rows from id {} could not be decoded: {e} — the stored bytes are corrupt; \
                 restore this node from its archive (GUIDE §15) or re-seed it from its primary \
                 (GUIDE §10)",
                tail.next_id
            );
            let _ = tail.sink.send(&EventFrame {
                id: tail.next_id,
                seq: 0,
                name: ERROR_FRAME,
                json: format!(
                    "{{\"id\":{},\"error\":{}}}",
                    tail.next_id,
                    serde_json::Value::String(error)
                ),
            });
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    for row in rows {
        tail.next_id = row.id.raw() + 1;
        // The predicate `validate_subscribe` also asks before refusing a
        // reshaped cursor.
        if !tail.sub.admits(&row.name, row.key.as_deref(), row.scope) {
            continue;
        }
        let entry = tail
            .sub
            .entries
            .iter()
            .find(|e| e.name == row.name)
            .expect("admits matched this row's name to one of the subscription's entries");
        // Names are escaped as JSON strings in both terminal frames below:
        // `Event::NAME` is hand-writable and may hold any character.
        if row.shape != Some(entry.fingerprint) {
            // Never decoded: this binary cannot prove those bytes are its own
            // shape. The tail ends here, the node does not, and every other
            // tail is untouched — the `charpente.gap` lifecycle.
            let _ = tail.sink.send(&EventFrame {
                id: row.id.raw(),
                seq: row.seq,
                name: RESHAPED_FRAME,
                json: format!(
                    "{{\"event\":{},\"id\":{},\"fix\":\"reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently\"}}",
                    serde_json::Value::String(entry.name.to_string()),
                    row.id.raw()
                ),
            });
            return Ok(false);
        }
        let json = match (entry.encode_json)(&row.payload) {
            Ok(json) => json,
            Err(e) => {
                let _ = tail.sink.send(&EventFrame {
                    id: row.id.raw(),
                    seq: row.seq,
                    name: ERROR_FRAME,
                    json: format!(
                        "{{\"event\":{},\"id\":{},\"error\":{}}}",
                        serde_json::Value::String(entry.name.to_string()),
                        row.id.raw(),
                        serde_json::Value::String(e.to_string())
                    ),
                });
                return Ok(false);
            }
        };
        let frame = EventFrame {
            id: row.id.raw(),
            seq: row.seq,
            name: entry.name,
            json,
        };
        match tail.sink.send(&frame) {
            SinkStatus::Ok => {}
            SinkStatus::Full | SinkStatus::Closed => return Ok(false),
        }
    }
    Ok(true)
}

/// The sim's real `EventSink`: buffers accepted frames, driven by a
/// workload-supplied `stall` closure that decides whether each `send`
/// succeeds or reports `Full` — the sim's stand-in for a slow or bounded
/// real consumer. `Arc<Mutex>` inside is the sim world's honest-uncontended
/// pattern (`SimSinkHandle` is the read side a workload keeps after the
/// sink itself is boxed into a `Tail`).
pub struct SimSink {
    frames: Arc<Mutex<Vec<EventFrame>>>,
    closed: Arc<Mutex<bool>>,
    stall: Box<dyn FnMut() -> bool + Send>,
}

/// The workload's read side of a `SimSink`: every frame the sink accepted,
/// in delivery order, and whether the sink has been dropped — which happens
/// exactly when the kernel drops a dead tail (drop-on-full or the terminal
/// gap), since the `Tail` (and the `Box<dyn EventSink>` inside it) goes with
/// it. `closed` is therefore a lifecycle signal, not a per-send status: a
/// send that itself reported `Full` is not recorded here (it was refused),
/// but the sink is not "closed" until the kernel actually drops the tail.
#[derive(Clone)]
pub struct SimSinkHandle {
    frames: Arc<Mutex<Vec<EventFrame>>>,
    closed: Arc<Mutex<bool>>,
}

impl SimSink {
    pub fn new(stall: Box<dyn FnMut() -> bool + Send>) -> (SimSink, SimSinkHandle) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(Mutex::new(false));
        (
            SimSink {
                frames: frames.clone(),
                closed: closed.clone(),
                stall,
            },
            SimSinkHandle { frames, closed },
        )
    }
}

impl EventSink for SimSink {
    fn send(&mut self, frame: &EventFrame) -> SinkStatus {
        if (self.stall)() {
            return SinkStatus::Full;
        }
        self.frames
            .lock()
            .expect("sim sink lock poisoned by an earlier panic")
            .push(frame.clone());
        SinkStatus::Ok
    }
}

impl Drop for SimSink {
    /// The tail's connection ends exactly when the `Tail` (and this boxed
    /// sink) is dropped — the kernel never calls a separate "close"; there
    /// is none on `EventSink`. Marking `closed` here, rather than from a
    /// `SinkStatus`, is what makes `SimSinkHandle::closed()` mean "this
    /// tail is gone" regardless of whether its last send happened to
    /// succeed (the terminal gap frame's send is not acted on either way).
    fn drop(&mut self) {
        *self
            .closed
            .lock()
            .expect("sim sink lock poisoned by an earlier panic") = true;
    }
}

impl SimSinkHandle {
    pub fn frames(&self) -> Vec<EventFrame> {
        self.frames
            .lock()
            .expect("sim sink lock poisoned by an earlier panic")
            .clone()
    }

    pub fn closed(&self) -> bool {
        *self
            .closed
            .lock()
            .expect("sim sink lock poisoned by an earlier panic")
    }
}

#[cfg(test)]
mod tests {
    //! Tenancy-completion spec §6 made `Subscription.entries` crate-private,
    //! so this is the one place a `SubEntry` is still built by hand. The test
    //! needs exactly that: an encoder that fails whatever the payload, with
    //! no shape check and no field ever read. Moved here from
    //! `tests/realtime.rs` unchanged in substance. That suite's
    //! `a_real_events_serialize_failure_fails_its_tail_not_the_node` covers
    //! the other case, a real `#[event]` whose field refuses to serialize.

    use std::io;

    use charpente_core::db::{Event, Tx};
    use charpente_core::event::EventRow;
    use charpente_core::table::{Codec, Unscoped, View};
    use charpente_sim::{FaultConfig, Sim};

    use crate::Schema;
    use crate::http::{
        ApiError, App, AppConfig, Ctx, Cursor, GlueError, Method, Request, Response, Route,
        RouteGlue, SubEntry, Subscription,
    };
    use crate::kernel::{Kernel, SimSource};
    use crate::wire::{TypeSchema, Wire};

    const SEC: u64 = 1_000_000_000;

    struct NoteAdded {
        n: u64,
    }

    impl Codec for NoteAdded {
        fn encode(&self, out: &mut Vec<u8>) {
            self.n.encode(out);
        }

        fn decode(input: &mut &[u8]) -> io::Result<NoteAdded> {
            Ok(NoteAdded {
                n: u64::decode(input)?,
            })
        }
    }

    impl Event for NoteAdded {
        const NAME: &'static str = "note_added";
        const FINGERPRINT: u64 = 0x7E57_0A0D;
        // A global event: it belongs to no tenant.
        type Scope = Unscoped;
    }

    fn emit_note_glue(
        tx: &mut Tx,
        _ctx: &Ctx,
        captures: &[String],
        _request: &Request,
    ) -> Result<Response, GlueError> {
        let n: u64 = captures[0].parse().expect("the test sends a numeric n");
        tx.emit(NoteAdded { n });
        Ok(Response::json(200, &n))
    }

    fn failing_feed_glue(
        _tx: &mut Tx,
        _ctx: &Ctx,
        _captures: &[String],
        cursor: Option<Cursor>,
    ) -> Result<Subscription, ApiError> {
        Ok(Subscription {
            entries: vec![SubEntry {
                name: NoteAdded::NAME,
                encode_json: |_: &[u8]| -> io::Result<String> {
                    Err(io::Error::other("encode exploded"))
                },
                fingerprint: NoteAdded::FINGERPRINT,
            }],
            key: None,
            cursor,
            scope: None,
        })
    }

    fn routes() -> Vec<Route> {
        vec![
            Route {
                method: Method::Post,
                pattern: "/note/:n",
                auth: false,
                public_scope: None,
                cross_tenant: false,
                name: "emit_note",
                glue: RouteGlue::Http(emit_note_glue),
                params: &[],
                request: None,
                response: || TypeSchema::Null,
                error: || <ApiError as Wire>::reference(),
                status: 200,
                conflict: None,
                register_types: |_| {},
                emits: &[],
                intent: None,
                headers: &[],
                raw_body: false,
            },
            Route {
                method: Method::Get,
                pattern: "/feed-failing",
                auth: false,
                public_scope: None,
                cross_tenant: false,
                name: "failing_feed",
                glue: RouteGlue::Sse(failing_feed_glue),
                params: &[],
                request: None,
                response: || TypeSchema::Null,
                error: || <ApiError as Wire>::reference(),
                status: 200,
                conflict: None,
                register_types: |_| {},
                emits: &[],
                intent: None,
                headers: &[],
                raw_body: false,
            },
        ]
    }

    /// Pushes `requests` at one instant and steps the kernel 16 times, every
    /// step required to succeed: nothing a subscriber does stops the node.
    fn run(kernel: &mut Kernel, sim: &Sim, requests: Vec<Request>) -> SimSource {
        let mut source = SimSource::new(Box::new(sim.clock()), sim.now().as_nanos() + 10 * SEC);
        let t = sim.now().as_nanos();
        for request in requests {
            source.push_at(t, request);
        }
        for _ in 0..16 {
            if let Err(e) = kernel.step(&mut source) {
                panic!("no step may fail — nothing a subscriber does stops the node: {e}");
            }
        }
        source
    }

    /// Payload-shapes spec §3/§6.5: an encode failure fails its own tail,
    /// never the node. The stream ends with `charpente.error`, naming the
    /// event and the row, and the node keeps serving.
    #[test]
    fn an_unencodable_event_fails_its_tail_not_the_node() {
        let sim = Sim::with_faults(0x2EB2_FA11, FaultConfig::none());
        let app = App::open(
            Box::new(sim.disk()),
            Schema::new(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )
        .unwrap()
        .mount(routes());
        let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();

        let source = run(
            &mut kernel,
            &sim,
            vec![
                Request::new(Method::Get, "/feed-failing"),
                Request::new(Method::Post, "/note/1"),
            ],
        );
        let rows: Vec<EventRow> = kernel
            .app()
            .db()
            .snapshot()
            .unwrap()
            .scan_from(0, 8)
            .unwrap();
        let sinks = source.sinks();
        let frames: Vec<(u64, u64, String, String)> = sinks.lock().unwrap()[0]
            .frames()
            .iter()
            .map(|f| (f.id, f.seq, f.name.to_string(), f.json.clone()))
            .collect();
        assert_eq!(
            frames,
            vec![(
                rows[0].id.raw(),
                rows[0].seq,
                "charpente.error".to_string(),
                format!(
                    r#"{{"event":"note_added","id":{},"error":"encode exploded"}}"#,
                    rows[0].id.raw()
                ),
            )],
            "one terminal error frame naming the event and the row"
        );

        let source = run(
            &mut kernel,
            &sim,
            vec![Request::new(Method::Post, "/note/2")],
        );
        let statuses: Vec<u16> = source
            .responses()
            .lock()
            .unwrap()
            .iter()
            .map(|(s, _)| *s)
            .collect();
        assert_eq!(statuses, vec![200], "the node keeps serving");
    }
}

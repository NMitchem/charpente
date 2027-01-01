//! `charpente_sim::drive`: the faulted phase, the fault-free tail and the
//! re-sends, one behaviour per step. Each test runs a tiny app on a pinned
//! seed, found by a bounded search (seeds 0xD7_0000 and up), and the comment
//! on each seed says what that seed shows. A pinned seed names a universe:
//! each test also asserts the case its seed was chosen for, so a change that
//! renames the universe fails on that assertion instead of passing on
//! another case.

use std::cell::Cell;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use charpente::auth::ApiKey;
use charpente::core::io::{
    Clock, Disk, Entropy, File, HttpMethod, IdempotencyKey as CallKey, Outbound, OutboundCall,
    OutboundReply, WallTime,
};
use charpente::core::job::{JobRow, JobStatus};
use charpente::http::{ApiError, App, AppConfig, Method, Request};
use charpente::kernel::JobError;
use charpente::outbound::{Call, Host, IdempotencyKey, Reply};
use charpente::{Id, Schema, Snapshot, Tx, View, job, jobs, route, routes, table};
use charpente_sim::checks::{
    clock_reopens_after, is_fault_fallout, keys_are_per_effect, outbound_settles_by_horizon,
};
use charpente_sim::drive::{Drive, Phase, TAIL_SETTLE_CAP};
use charpente_sim::outbound::Remote;
use charpente_sim::rng::Rng;
use charpente_sim::{Excused, FaultConfig, Outage, Sim, SimDisk};

#[table(global)]
struct Note {
    id: Id<Note>,
    n: u64,
}

/// Note 400 is the app's own 400, note 500 its own 500 (a handler's error,
/// not fault fallout); note 401 is the app's own 400 whose message holds a
/// word the fallout classifier matches; any other note is stored.
#[route(POST "/notes/:id", public)]
fn add_note(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    match id.raw() {
        400 => Err(ApiError::BadRequest("note 400 is refused".to_string())),
        401 => Err(ApiError::BadRequest(
            "note 401 was injected twice".to_string(),
        )),
        500 => Err(ApiError::Internal("the ledger is closed".to_string())),
        n => {
            tx.put(&Note { id, n });
            Ok(id)
        }
    }
}

fn notes(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![add_note]))
}

fn post(id: u64) -> Request {
    Request::new(Method::Post, format!("/notes/{id}"))
}

/// The requests the disk-fault tests send: the app's 400, its own 500, then
/// six notes, one millisecond apart. The seeds below were searched with
/// exactly this list.
const NOTES: [u64; 8] = [400, 500, 1, 2, 3, 4, 5, 6];

fn posts(ids: &[u64]) -> Vec<(Duration, Request)> {
    ids.iter()
        .enumerate()
        .map(|(i, id)| (Duration::from_millis(i as u64), post(*id)))
        .collect()
}

/// Injected write and sync errors at `rate`, on top of the default crash
/// model.
fn disk_faults(rate: f64) -> FaultConfig {
    FaultConfig {
        write_error: rate,
        sync_error: rate,
        ..FaultConfig::default()
    }
}

/// Each answer's status, with `f` marking a 5xx whose body is fault fallout:
/// `"400"`, `"500f"`, `"-"` for none.
fn shape(answers: &[Option<(u16, Vec<u8>)>]) -> Vec<String> {
    answers
        .iter()
        .map(|answer| match answer {
            None => "-".to_string(),
            Some((status, body)) if is_fault_fallout(&String::from_utf8_lossy(body)) => {
                format!("{status}f")
            }
            Some((status, _)) => status.to_string(),
        })
        .collect()
}

/// An `Id` answers as a JSON string.
fn id_body(id: u64) -> Vec<u8> {
    format!("\"{id}\"").into_bytes()
}

/// Always fails, so its retries must run out in the tail: a job the tail
/// carries to Dead.
#[job(global, retain_dead, retry(max = 3, backoff = "1s"))]
struct Doomed {
    note: Id<Note>,
}

impl Doomed {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Err(JobError::app(format!("note {} is doomed", self.note.raw())))
    }
}

/// The 1 s schedule's job.
#[job(global, retain_dead)]
struct Beat {
    n: u64,
}

impl Beat {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Ok(())
    }
}

#[route(POST "/doomed/:id", public)]
fn doom(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Doomed { note: id });
    Ok(id)
}

fn scheduled(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![doom])
    .mount_jobs(jobs![Doomed, Beat])
    .schedule("beat", Duration::from_secs(1), || Beat { n: 0 }))
}

/// The notes app with the 1 s beat. The beat's schedule row is what records
/// a wall time in the store, so a clock left behind it is refused at open.
fn ticking(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![add_note])
    .mount_jobs(jobs![Beat])
    .schedule("beat", Duration::from_secs(1), || Beat { n: 0 }))
}

/// One mail per note, to a declared host.
#[job(
    global,
    retain_dead,
    outbound = "mail.example",
    retry(max = 8, backoff = "500ms"),
    timeout = "2s"
)]
struct Mail {
    note: Id<Note>,
}

impl Mail {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(
            Call::post("/send")
                .header("idempotency-key", key.as_str())
                .form(&[("note", self.note.raw().to_string())]),
        ))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        match reply.status() {
            200 => Ok(()),
            s => Err(JobError::app(format!("mail.example answered {s}"))),
        }
    }
}

#[route(POST "/mail/:id", public)]
fn send_mail(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Mail { note: id });
    Ok(id)
}

fn mailer(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![send_mail])
    .mount_jobs(jobs![Mail])
    .outbound(Host::new("mail.example")))
}

fn mails(ids: std::ops::RangeInclusive<u64>) -> Vec<(Duration, Request)> {
    ids.map(|id| {
        (
            Duration::from_millis(id),
            Request::new(Method::Post, format!("/mail/{id}")),
        )
    })
    .collect()
}

/// Answers 200 and counts every call that reaches it.
struct Counting(Arc<AtomicU64>);

impl Remote for Counting {
    fn handle(&mut self, _call: &OutboundCall, _rng: &mut Rng) -> OutboundReply {
        self.0.fetch_add(1, Ordering::Relaxed);
        OutboundReply {
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

/// Every outbound fault the sim has injected so far.
fn outbound_faults(sim: &Sim) -> u64 {
    let coverage = sim.coverage();
    [
        "fault:outbound_refused",
        "fault:outbound_lost_request",
        "fault:outbound_lost_reply",
        "fault:outbound_throttle",
        "fault:outbound_slow",
    ]
    .iter()
    .map(|key| coverage.get(key).copied().unwrap_or(0))
    .sum()
}

fn job_statuses(snap: &Snapshot) -> Vec<JobStatus> {
    snap.scan::<JobRow>()
        .unwrap()
        .into_iter()
        .map(|row| row.status)
        .collect()
}

#[test]
fn a_fallout_crash_in_the_faulted_phase_is_not_a_skip() {
    // 0xD7_0005 at rate 0.05: the app boots and answers five requests, then a
    // commit meets an injected fault: notes 2 and 3 get the fallout 500, the
    // poisoned kernel stops, and notes 4 to 6 go unanswered.
    let sim = Sim::with_faults(0xD7_0005, disk_faults(0.05));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&NOTES), Duration::from_secs(1))
        .expect("fault fallout ends the phase, never fails it");
    assert_eq!(
        shape(&phase.answers),
        ["400", "500", "200", "500f", "500f", "-", "-", "-"],
        "the seed's case: the kernel stopped on fault fallout mid-phase"
    );
    assert_eq!(
        sim.gave_up(),
        None,
        "a crash in the faulted phase is no give-up"
    );
    let recovered = drive.recover(&phase, Duration::from_secs(1)).unwrap();
    assert!(
        recovered.is_some(),
        "the tail runs after a crash in the faulted phase: it is not a skip"
    );
    assert_eq!(sim.gave_up(), None);
}

#[test]
fn a_first_boot_lost_to_fallout_still_reaches_the_tail_and_resends_everything() {
    // 0xD7_0000 at rate 0.3: all eight boots of the faulted phase meet an
    // injected fault (`boot:exhausted`), so nothing is sent before the tail.
    let sim = Sim::with_faults(0xD7_0000, disk_faults(0.3));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&NOTES), Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        sim.coverage().get("boot:exhausted").copied(),
        Some(1),
        "the seed's case: the first boot never got past fallout"
    );
    assert!(phase.answers.iter().all(Option::is_none), "an empty phase");
    assert_eq!(sim.gave_up(), None, "a lost first boot is no give-up");
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    let resent: Vec<Option<u16>> = (0..NOTES.len()).map(|i| recovered.status(i)).collect();
    assert_eq!(
        resent,
        [400, 500, 200, 200, 200, 200, 200, 200].map(Some),
        "every request is sent in the tail, the 400 and the 500 included"
    );
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    for n in 1..=6 {
        assert!(
            snap.get::<Note>(Id::from_raw(n)).unwrap().is_some(),
            "note {n}"
        );
    }
    assert_eq!(sim.gave_up(), None);
}

#[test]
fn only_unanswered_or_fallout_answers_are_resent() {
    // 0xD7_000D at rate 0.05: the phase holds every kind of answer: the app's
    // 400, its own 500 ("the ledger is closed"), a 200, two fallout 500s and
    // three unanswered requests. Re-sending every non-200 would re-send the
    // 400 and the 500; re-sending every 5xx would re-send the 500; re-sending
    // only the unanswered would skip the fallout 500s.
    let sim = Sim::with_faults(0xD7_000D, disk_faults(0.05));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&NOTES), Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        shape(&phase.answers),
        ["400", "500", "200", "500f", "500f", "-", "-", "-"],
        "the seed's case"
    );
    let own_500 = &phase.answers[1].as_ref().unwrap().1;
    assert_eq!(own_500, br#"{"error":"the ledger is closed"}"#);
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(
        shape(&recovered.resent),
        ["-", "-", "-", "200", "200", "200", "200", "200"],
        "only the fallout 500s and the unanswered are re-sent"
    );
}

#[test]
fn an_apps_own_4xx_is_not_resent_even_when_its_body_reads_as_fallout() {
    // No faults: the case is the app's own 400 whose message holds a word the
    // fallout classifier matches ("injected"), which any seed shows. Only the
    // re-send rule's 5xx bound keeps it from being re-sent.
    let sim = Sim::with_faults(0xD7_6000, FaultConfig::none());
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&[401, 1]), Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        shape(&phase.answers),
        ["400f", "200"],
        "the case: the app's own 400 reads as fallout to the classifier"
    );
    assert_eq!(
        phase.answers[0].as_ref().unwrap().1,
        br#"{"error":"note 401 was injected twice"}"#
    );
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(
        recovered.resent,
        [None, None],
        "a 4xx is the app's answer, whatever its body says"
    );
}

#[test]
fn resent_answers_are_reported_apart() {
    // 0xD7_0019 at rate 0.05: the first four requests are answered (400, 500,
    // 200, 200), then two fallout 500s and two unanswered. The re-sent run
    // starts at index 4, so an answer filed under its position among the
    // re-sends (0 to 3) instead of its request would land on an answered one.
    let sim = Sim::with_faults(0xD7_0019, disk_faults(0.05));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&NOTES), Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        shape(&phase.answers),
        ["400", "500", "200", "200", "500f", "500f", "-", "-"],
        "the seed's case"
    );
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(recovered.resent.len(), NOTES.len());
    for (i, id) in NOTES.iter().enumerate() {
        let want = (i >= 4).then(|| (200, id_body(*id)));
        assert_eq!(recovered.resent[i], want, "request {i} (note {id})");
    }
}

#[test]
fn a_durable_refusal_in_the_tail_gives_the_run_up() {
    // 0xD7_1000 with only bit_flip on, at 1.0: the phase runs fault-free and
    // ends clean, which checkpoints, and the tail's power cycle flips a bit at
    // or below the store's horizon. Every seed of 0xD7_1000..+60 does this.
    let sim = Sim::with_faults(
        0xD7_1000,
        FaultConfig {
            bit_flip: 1.0,
            ..FaultConfig::none()
        },
    );
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&[1, 2, 3, 4, 5, 6]), Duration::from_secs(1))
        .unwrap();
    assert!(
        phase.answers.iter().all(|a| matches!(a, Some((200, _)))),
        "the seed's case: the refusal is the tail's, after a clean phase"
    );
    let recovered = drive.recover(&phase, Duration::from_secs(1)).unwrap();
    assert!(recovered.is_none(), "a durable refusal gives the run up");
    assert!(corruption_fired(&sim));
    assert_eq!(sim.coverage().get("boot:durable-refusal").copied(), Some(1));
    assert_eq!(
        sim.gave_up(),
        Some(
            "the boot was refused: injected corruption reached durable data at or below the \
             store's horizon, which no restart clears, so nothing past it was adjudicated"
        )
    );
}

#[test]
fn a_clock_stop_ends_the_phase_and_the_tail_waits_out_the_refusal() {
    // 0xD7_8006 with only the clock's step-back (0.02 a read, up to 120 s)
    // and downtime (0.5 a power cycle, up to 3 days) axes on: 15 of the 30
    // notes are answered, then one step back beyond the 60 s tolerance stops
    // the kernel ("clock went backwards"), which only `clock_fallout` calls
    // fallout. The tail's power cycle draws no downtime jump, so the beat's
    // recorded time is still more than the tolerance ahead of the clock and
    // the tail's kernel is refused at open; the tail waits that out once. 50
    // of 0xD7_8000..+200 show both.
    let sim = Sim::with_faults(
        0xD7_8006,
        FaultConfig {
            clock_step_back: (0.02, Duration::from_secs(120)),
            clock_downtime: (0.5, Duration::from_secs(3 * 86_400)),
            ..FaultConfig::none()
        },
    );
    let drive = Drive::new(&sim, ticking);
    let requests: Vec<(Duration, Request)> = (1..=30)
        .map(|n| (Duration::from_millis(n * 100), post(n)))
        .collect();
    let phase = drive
        .faulted_phase(&requests, Duration::from_secs(4))
        .expect("a clock stop the run's clock faults explain ends the phase, never fails it");
    let cov = |key: &str| sim.coverage().get(key).copied();
    assert_eq!(
        shape(&phase.answers),
        [vec!["200"; 15], vec!["-"; 15]].concat(),
        "the seed's case: the kernel stopped mid-phase"
    );
    assert_eq!(cov("clock:stepped-back:beyond-tolerance"), Some(1));
    assert_eq!(cov("fault:write_error"), None, "no disk fault ran");
    assert_eq!(cov("restart:process"), None);
    assert_eq!(
        sim.gave_up(),
        None,
        "a clock stop in the phase is no give-up"
    );
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .expect("the tail's refusal at open is waited out, not a failure")
        .expect("the tail boots after one wait");
    assert_eq!(
        cov("restart:process"),
        Some(1),
        "the seed's case: the tail was refused once and restarted after the wait"
    );
    assert_eq!(cov("clock:downtime"), None);
    assert_eq!(sim.gave_up(), None);
    assert_eq!(
        shape(&recovered.resent),
        [vec!["-"; 15], vec!["200"; 15]].concat(),
        "the tail re-sends the 15 the stop left unanswered"
    );
}

/// A tail the clock keeps refusing fails the run. Each build stamps an API
/// key an hour ahead of the node's clock, so the kernel's open is refused
/// again after every wait. A real store's refusal clears after one wait, so a
/// third is a platform clock defect, never a give-up.
#[test]
fn a_tail_the_clock_keeps_refusing_fails_the_run() {
    // Only the clock's skew is on, and it acts at the build's first read, so
    // `clock_fallout` excuses every refusal and each is waited out. Every
    // boot is refused by construction, so any seed with a skew shows it.
    let sim = Sim::with_faults(
        0xD7_9000,
        FaultConfig {
            clock_skew: 90_000_000_000,
            ..FaultConfig::none()
        },
    );
    let boots = Cell::new(0u64);
    let drive = Drive::new(&sim, |sim: &Sim| {
        boots.set(boots.get() + 1);
        let mut app = notes(sim)?;
        let ahead = WallTime::from_nanos(sim.clock().wall().as_nanos() + 3_600_000_000_000);
        app.transact_for_tests(|tx| {
            tx.put(&ApiKey {
                id: Id::from_raw(boots.get()),
                key_hash: String::new(),
                subject: "ahead".to_string(),
                created_at: ahead,
            });
            Ok::<(), io::Error>(())
        })
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
        Ok(app)
    });
    let phase = Phase {
        requests: vec![post(1)],
        answers: vec![None],
    };
    let err = match drive.recover(&phase, Duration::from_secs(1)) {
        Err(err) => err,
        Ok(recovered) => panic!(
            "a tail the clock refuses after two waits fails the run, but it booted: {}, gave up: \
             {:?}",
            recovered.is_some(),
            sim.gave_up()
        ),
    };
    let cov = |key: &str| sim.coverage().get(key).copied();
    assert_eq!(cov("clock:skewed"), Some(1), "the case: a clock axis acted");
    assert_eq!(
        (boots.get(), cov("restart:process")),
        (3, Some(2)),
        "three refusals: two waits, each with its restart, and no third"
    );
    let defect = "the boot was refused for the clock a third time, after two waits past the \
                  instant each refusal named. One wait always suffices, since nothing moves the \
                  clock or the recorded time in between, so this is a platform clock defect, \
                  not the app's: report it with this run's seed. The third refusal: the \
                  fault-free tail could not boot: ";
    let refusal = err
        .strip_prefix(defect)
        .unwrap_or_else(|| panic!("the text names the defect: {err}"));
    assert!(
        refusal.starts_with("refusing to open: this node's wall clock reads ")
            && clock_reopens_after(refusal).is_some(),
        "the refusal's own text follows, once: {refusal}"
    );
}

#[test]
fn the_tail_runs_to_its_horizon_so_cron_and_retries_drain() {
    // 0xD7_3000 with no faults: the case is the tail's horizon, which no fault
    // touches. The phase ends at 500 ms, before Doomed's first retry and the
    // first beat, so both are the tail's to drain.
    let sim = Sim::with_faults(0xD7_3000, FaultConfig::none());
    let drive = Drive::new(&sim, scheduled);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/doomed/7"))],
            Duration::from_millis(500),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(30))
        .unwrap()
        .expect("the fault-free tail boots");
    let stats = recovered.kernel.stats();
    assert!(
        stats.cron_ticks >= 29,
        "a 1 s schedule over a 30 s tail ticks at least 29 times: {stats:?}"
    );
    assert_eq!(stats.jobs_dead, 1, "Doomed's retries ran out in the tail");
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    let statuses = job_statuses(&snap);
    assert!(
        statuses
            .iter()
            .all(|s| matches!(s, JobStatus::Done | JobStatus::Dead)),
        "no job is left Pending at the tail's horizon: {statuses:?}"
    );
}

#[test]
fn an_outbound_app_without_a_registered_remote_names_the_fix() {
    // No faults: the case is the workload's missing sim.remote, which any
    // seed shows.
    let want = "the app calls mail.example, but the workload registered no model for it — \
                call sim.remote(\"mail.example\", …) before Drive::faulted_phase";
    let sim = Sim::with_faults(0xD7_4000, FaultConfig::none());
    let drive = Drive::new(&sim, mailer);
    let err = drive
        .faulted_phase(&mails(1..=1), Duration::from_secs(1))
        .err()
        .expect("the faulted phase cannot build an outbound kernel");
    assert_eq!(err, want);
    // A phase whose first boot was lost reaches the tail with the same gap.
    let phase = Phase {
        requests: mails(1..=1).into_iter().map(|(_, r)| r).collect(),
        answers: vec![None],
    };
    let err = drive
        .recover(&phase, Duration::from_secs(1))
        .err()
        .expect("the tail cannot build an outbound kernel either");
    assert_eq!(err, want);
}

#[test]
fn the_tail_quiesces_outbound_only_when_the_app_declares_hosts() {
    // An app that declares a host. 0xD7_2009: the phase meets nine outbound
    // faults, and five calls reach the remote in the tail, the most of
    // 0xD7_2000..+20, so a tail left noisy would almost surely fault again.
    let sim = Sim::with_faults(
        0xD7_2009,
        FaultConfig {
            outbound_refused: 0.3,
            outbound_lost_request: 0.2,
            outbound_lost_reply: 0.2,
            outbound_throttle: 0.2,
            outbound_latency: (Duration::from_millis(1), Duration::from_millis(20)),
            ..FaultConfig::none()
        },
    );
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("mail.example", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, mailer);
    let phase = drive
        .faulted_phase(&mails(1..=6), Duration::from_secs(1))
        .unwrap();
    let phase_faults = outbound_faults(&sim);
    let phase_calls = calls.load(Ordering::Relaxed);
    assert_eq!(phase_faults, 9, "the seed's case: the phase is noisy");
    let recovered = drive
        .recover(&phase, Duration::from_secs(300))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(
        calls.load(Ordering::Relaxed) - phase_calls,
        5,
        "the seed's case: the tail calls out"
    );
    assert_eq!(
        outbound_faults(&sim),
        phase_faults,
        "no outbound fault fires in the tail of an app that declares a host"
    );
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    assert_eq!(job_statuses(&snap), [JobStatus::Done; 6]);

    // An app that declares none. Every call is refused (rate 1.0), so the
    // seed does not matter: a call started after its tail is refused unless
    // the tail switched outbound faults off.
    let sim = Sim::with_faults(
        0xD7_2100,
        FaultConfig {
            outbound_refused: 1.0,
            ..FaultConfig::none()
        },
    );
    sim.remote("probe.example", Counting(Arc::new(AtomicU64::new(0))));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&[1]), Duration::from_secs(1))
        .unwrap();
    drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    let probe = sim.outbound(&["probe.example"]).unwrap();
    probe
        .start(
            0,
            OutboundCall {
                host: "probe.example",
                method: HttpMethod::Post,
                path: "/".to_string(),
                headers: Vec::new(),
                body: Vec::new(),
                key: CallKey::from_bytes([0; 16]),
            },
        )
        .unwrap();
    assert_eq!(
        sim.coverage().get("fault:outbound_refused").copied(),
        Some(1),
        "the tail of an app with no hosts leaves outbound faults on"
    );
}

#[test]
#[should_panic(
    expected = "contract: Drive::recover's phase must hold one answer per request — pass the \
                Phase Drive::faulted_phase returned, or one answer (None to send it) per request"
)]
fn recover_refuses_a_phase_without_one_answer_per_request() {
    // No faults: the contract panics before the sim runs anything, so any
    // seed shows it.
    let sim = Sim::with_faults(0xD7_5000, FaultConfig::none());
    let drive = Drive::new(&sim, notes);
    let phase = Phase {
        requests: vec![post(1), post(2)],
        answers: vec![None],
    };
    let _ = drive.recover(&phase, Duration::from_secs(1));
}

/// A request past the faulted phase's horizon would never be sent under
/// faults: the phase's source stops at the horizon, its answer stays `None`,
/// and only the fault-free tail sends it. A request exactly at the horizon is
/// still served, so the contract is on the last offset alone.
#[test]
#[should_panic(
    expected = "contract: Drive::faulted_phase's last request is 1.5s from the phase's start, \
                past its 1s horizon, so the faulted phase would never send it and only the \
                fault-free tail would — raise the horizon past the last request, or space the \
                requests closer"
)]
fn faulted_phase_refuses_a_request_past_its_horizon() {
    // No faults: the contract panics before the sim runs anything, so any
    // seed shows it.
    let sim = Sim::with_faults(0xD7_5001, FaultConfig::none());
    let drive = Drive::new(&sim, notes);
    let requests = [
        (Duration::from_secs(1), post(1)),
        (Duration::from_millis(1500), post(2)),
    ];
    let _ = drive.faulted_phase(&requests, Duration::from_secs(1));
}

/// The contract's boundary: a request exactly at the horizon is no breach,
/// and the phase sends it.
#[test]
fn a_request_at_the_horizon_is_sent_in_the_phase() {
    let sim = Sim::with_faults(0xD7_5001, FaultConfig::none());
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&[(Duration::from_secs(1), post(1))], Duration::from_secs(1))
        .unwrap();
    assert_eq!(phase.answers, vec![Some((200, id_body(1)))]);
}

/// The tail's three ways not to boot, each with its own text. No faults run:
/// each failure is the build's doing, so no seed is needed to show it, and
/// the drive sends one request through a hand-built phase.
#[test]
fn a_tail_that_cannot_boot_says_so() {
    let send_one = || Phase {
        requests: vec![post(1)],
        answers: vec![None],
    };

    // Every boot meets fault fallout: each one arms a crash on its first disk
    // op, so all eight crash and nothing gives the run up.
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let boots = Cell::new(0u32);
    let drive = Drive::new(&sim, |sim: &Sim| {
        boots.set(boots.get() + 1);
        sim.crash_disk_after(0);
        notes(sim)
    });
    let err = drive
        .recover(&send_one(), Duration::from_secs(1))
        .err()
        .expect("eight boots lost to fallout");
    assert_eq!(err, "the fault-free tail could not boot");
    assert_eq!(boots.get(), 8);
    assert_eq!(sim.coverage().get("boot:exhausted").copied(), Some(1));
    assert_eq!(sim.gave_up(), None);

    // The app opens, and the kernel cannot be built: a crash on the kernel's
    // first disk op (offset 0 of the search in the next test).
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let drive = Drive::new(&sim, |sim: &Sim| {
        let app = notes(sim)?;
        sim.crash_disk_after(0);
        Ok(app)
    });
    let err = drive
        .recover(&send_one(), Duration::from_secs(1))
        .err()
        .expect("the kernel cannot be built");
    assert_eq!(
        err,
        "the fault-free tail could not boot: simulated crash: the disk is gone until Sim::restart()"
    );

    // The build fails with an error of its own, not fault fallout.
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let drive = Drive::new(&sim, |_: &Sim| Err(io::Error::other("the schema moved")));
    let err = drive
        .recover(&send_one(), Duration::from_secs(1))
        .err()
        .expect("the build fails");
    assert_eq!(err, "the fault-free tail could not boot: the schema moved");
}

#[test]
fn a_tail_kernel_stop_is_reported_in_the_kernels_words() {
    // No faults. The build arms a crash two disk ops after the tail's App
    // opens: a search of offsets 0..40 put 0 and 1 in the kernel's build, 2 to
    // 4 in the re-sent request's commit (the engine poisons and the kernel
    // stops, as here), and 29 on past the run.
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let drive = Drive::new(&sim, |sim: &Sim| {
        let app = notes(sim)?;
        sim.crash_disk_after(2);
        Ok(app)
    });
    let phase = Phase {
        requests: vec![post(1), post(2)],
        answers: vec![None, None],
    };
    let err = drive
        .recover(&phase, Duration::from_secs(1))
        .err()
        .expect("the tail's kernel stops");
    assert_eq!(
        err,
        "the fault-free tail's kernel stopped: the engine is poisoned (a request-path IO failure \
         made durability unknowable) — the request received its 500; restart the process to \
         recover from the WAL"
    );
}

/// The faulted phase's kernel, the two ways it ends: fault fallout ends the
/// phase, and anything else fails it with its own text. Each case is the
/// build's doing, so no faults run and no seed is searched.
#[test]
fn a_kernel_build_lost_to_fallout_ends_the_faulted_phase() {
    // The first boot arms a crash on the kernel's first disk op (offset 0 of
    // the search in `a_tail_kernel_stop_is_reported_in_the_kernels_words`):
    // the App opens, and the kernel cannot be built.
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let boots = Cell::new(0u32);
    let drive = Drive::new(&sim, |sim: &Sim| {
        let app = notes(sim)?;
        boots.set(boots.get() + 1);
        if boots.get() == 1 {
            sim.crash_disk_after(0);
        }
        Ok(app)
    });
    let phase = drive
        .faulted_phase(&posts(&[1, 2]), Duration::from_secs(1))
        .expect("fallout building the kernel ends the phase, never fails it");
    assert!(
        sim.disk_crashed() && boots.get() == 1,
        "the case: one boot, and its kernel's build met the crash"
    );
    assert_eq!(shape(&phase.answers), ["-", "-"], "nothing was sent");
    assert_eq!(
        sim.gave_up(),
        None,
        "a kernel lost to fallout is no give-up"
    );
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(
        (recovered.status(0), recovered.status(1)),
        (Some(200), Some(200)),
        "the tail sends what the lost kernel never answered"
    );
}

#[test]
fn a_kernel_refused_by_name_fails_the_faulted_phase_with_its_text() {
    // The job calls mail.example and the app declares no Host for it: the
    // kernel refuses to build, by name. A refusal is not fault fallout.
    let sim = Sim::with_faults(0xD7_4000, FaultConfig::none());
    sim.remote("mail.example", Counting(Arc::new(AtomicU64::new(0))));
    let drive = Drive::new(&sim, |sim: &Sim| {
        Ok(App::open(
            Box::new(sim.disk()),
            Schema::new().table::<Note>(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )?
        .mount(routes![send_mail])
        .mount_jobs(jobs![Mail]))
    });
    let err = drive
        .faulted_phase(&mails(1..=1), Duration::from_secs(1))
        .err()
        .expect("the kernel refuses to build");
    assert_eq!(
        err,
        "kernel: job Mail calls mail.example, which has no Host entry — add \
         app.outbound(Host::new(\"mail.example\")) with the credentials it needs (GUIDE §6)"
    );
}

/// Set by `unplug`'s handler, after which `Unplugged` refuses every
/// `Disk::open`. Only the test below mounts `unplug` or opens `Unplugged`.
static UNPLUGGED: AtomicBool = AtomicBool::new(false);

#[route(POST "/unplug/:id", public)]
fn unplug(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    UNPLUGGED.store(true, Ordering::Relaxed);
    tx.put(&Note { id, n: id.raw() });
    Ok(id)
}

/// The sim's disk until `unplug` runs; then every `open` fails with an error
/// of the test's own, which names no fault, so nothing reads it as fallout.
struct Unplugged(SimDisk);

impl Disk for Unplugged {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        if UNPLUGGED.load(Ordering::Relaxed) {
            return Err(io::Error::other("the test unplugged the disk"));
        }
        self.0.open(path)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.0.remove(path)
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.0.list(prefix)
    }

    fn sync_dir(&self, prefix: &str) -> io::Result<()> {
        self.0.sync_dir(prefix)
    }
}

#[test]
fn a_kernel_stop_that_is_not_fallout_fails_the_faulted_phase_with_its_text() {
    // The request is answered, and the kernel's clean-shutdown checkpoint
    // then cannot open its file: the run stops on an error that is not fault
    // fallout.
    let sim = Sim::with_faults(0xD7_7000, FaultConfig::none());
    let drive = Drive::new(&sim, |sim: &Sim| {
        Ok(App::open(
            Box::new(Unplugged(sim.disk())),
            Schema::new().table::<Note>(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )?
        .mount(routes![unplug]))
    });
    let unplug_one = [(
        Duration::from_millis(1),
        Request::new(Method::Post, "/unplug/1"),
    )];
    let err = drive
        .faulted_phase(&unplug_one, Duration::from_secs(1))
        .err()
        .expect("the kernel's run stops on an error that is not fallout");
    assert!(
        UNPLUGGED.load(Ordering::Relaxed),
        "the case: the handler ran, so the stop came from the kernel's run, not its build"
    );
    assert_eq!(err, "the test unplugged the disk");
}

/// Task 5 (0.5.0) (d): a timed job never runs before its due time in true
/// time. The route enqueues at `tx.now() + d`; the job is outbound so that
/// the run is seen from outside the kernel, which cannot reach the `Sim`: the
/// remote model records which note each call is for, and the sim's delivery
/// record gives the true time the call arrived (a call arrives after it
/// started, so its arrival bounds the run from above).
#[table(global)]
struct Booked {
    id: Id<Booked>,
}

#[table(global)]
struct Ran {
    id: Id<Ran>,
    times: u64,
}

thread_local! {
    /// Note number -> the due time (wall nanoseconds) its latest enqueue
    /// meant. A universe runs on one thread, so this is that universe's.
    static NOTED: std::cell::RefCell<std::collections::BTreeMap<u64, u64>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[job(
    global,
    retain_dead,
    outbound = "later.test",
    retry(max = 8, backoff = "500ms"),
    timeout = "2s"
)]
struct Timed {
    n: u64,
}

impl Timed {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(
            Call::post("/ran")
                .header("idempotency-key", key.as_str())
                .form(&[("n", self.n.to_string())]),
        ))
    }

    fn settle(self, tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        if reply.status() != 200 {
            return Err(JobError::app(format!(
                "later.test answered {}",
                reply.status()
            )));
        }
        let id = Id::<Ran>::from_raw(self.n);
        let times = tx.get(id).map_err(|e| JobError::app(e.to_string()))?;
        tx.put(&Ran {
            id,
            times: times.map_or(0, |r| r.times) + 1,
        });
        Ok(())
    }
}

/// Enqueues the timed job at `due` and notes the due time it was meant for.
fn note_enqueued(tx: &mut Tx, n: u64, due: WallTime) {
    tx.enqueue_at(due, Timed { n });
    NOTED.with(|m| m.borrow_mut().insert(n, due.as_nanos()));
}

/// Idempotent per note: a re-sent request finds its marker and enqueues
/// nothing, so a note has at most one job however often it is sent.
#[route(POST "/later/:id/:ms", public)]
fn later(tx: &mut Tx, id: Id<Booked>, ms: String) -> Result<Id<Booked>, ApiError> {
    let n = id.raw();
    let ms: u64 = ms
        .parse()
        .map_err(|_| ApiError::BadRequest(format!("{ms} is not a number of milliseconds")))?;
    if tx
        .get(id)
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .is_none()
    {
        tx.put(&Booked { id });
        let due = WallTime::from_nanos(tx.now().as_nanos() + ms * 1_000_000);
        note_enqueued(tx, n, due);
    }
    Ok(id)
}

fn timed_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Booked>().table::<Ran>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![later])
    .mount_jobs(jobs![Timed])
    .outbound(Host::new("later.test")))
}

/// The clock axes on in every universe, as in determinism.rs, and a short
/// outbound latency: the call's arrival then bounds the run closely enough
/// to see a job run seconds early.
fn timed_axes(seed: u64, cfg: &mut FaultConfig) {
    let mut r = Rng::new(seed ^ 0x7A_C10C);
    cfg.clock_skew = r.between(0, 120_000_000_000) as i64;
    cfg.clock_step_back = (0.01, Duration::from_secs(120));
    cfg.clock_downtime = (0.5, Duration::from_secs(3 * 86_400));
    cfg.outbound_latency = (Duration::from_millis(1), Duration::from_millis(50));
}

const TIMED_UNIVERSES: u64 = 256;
const TIMED_DOWNTIME_FLOOR: u64 = 100;

fn timed_universe(sim: &mut Sim) -> Result<(), String> {
    NOTED.with(|m| m.borrow_mut().clear());
    // Which note each arriving call is for, in arrival order (the order of
    // `sim.outbound_deliveries()`, which is pushed at the same step).
    let arrivals = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let seen = arrivals.clone();
    sim.remote(
        "later.test",
        charpente_sim::outbound::from_fn(move |call: &OutboundCall| {
            let n = String::from_utf8_lossy(&call.body)
                .strip_prefix("n=")
                .and_then(|s| s.parse().ok())
                .expect("the call's form body is n=<note>");
            seen.lock().unwrap().push(n);
            OutboundReply {
                status: 200,
                headers: Vec::new(),
                body: Vec::new(),
            }
        }),
    );
    // (virtual boot instant, the offset the boot started with). Offsets peak
    // at boots: a power cycle's downtime jump precedes the build and reads
    // only step back, so the largest offset any reading up to an instant
    // carried is the largest among the boots up to it. A jump from a later
    // restart therefore does not loosen a note that arrived before it.
    let boots = std::cell::RefCell::new(Vec::<(u64, i64)>::new());
    let drive = Drive::new(sim, |s: &Sim| {
        boots
            .borrow_mut()
            .push((s.now().as_nanos(), s.clock().offset()));
        timed_app(s)
    });
    let mut r = Rng::new(sim.seed() ^ 0x71_3D);
    let requests: Vec<(Duration, Request)> = (1..=8u64)
        .map(|n| {
            let ms = r.between(500, 6_000);
            (
                Duration::from_millis(n * 100),
                Request::new(Method::Post, format!("/later/{n}/{ms}")),
            )
        })
        .collect();
    let phase = drive.faulted_phase(&requests, Duration::from_secs(4))?;
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(200))? else {
        return Ok(());
    };
    let snap = recovered
        .kernel
        .app()
        .db()
        .snapshot()
        .map_err(|e| e.to_string())?;
    let booked: Vec<u64> = snap
        .scan::<Booked>()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|b| b.id.raw())
        .collect();
    let ran: std::collections::BTreeMap<u64, u64> = snap
        .scan::<Ran>()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|r| (r.id.raw(), r.times))
        .collect();
    let noted = NOTED.with(|m| m.borrow().clone());
    let deliveries = sim.outbound_deliveries();
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(
        arrivals.len(),
        deliveries.len(),
        "contract: one delivery record per arrival"
    );
    let mut first_arrival = std::collections::BTreeMap::new();
    for (n, d) in arrivals.iter().zip(&deliveries) {
        first_arrival.entry(*n).or_insert(d.at);
    }
    for &n in &booked {
        sim.cover("timed:checked");
        let due = *noted
            .get(&n)
            .ok_or_else(|| format!("note {n} is booked but its enqueue was never noted"))?;
        if ran.get(&n) != Some(&1) {
            return Err(format!(
                "note {n}'s timed job ran {:?} times by the end of the tail, not exactly once",
                ran.get(&n)
            ));
        }
        let at = first_arrival[&n];
        let true_run = i128::from(at) + i128::from(charpente_sim::SIM_WALL_BASE_NANOS);
        let peak = boots
            .borrow()
            .iter()
            .filter(|&&(boot, _)| boot <= at)
            .map(|&(_, offset)| offset)
            .max()
            .expect("a call arrives after the boot that sent it");
        let bound = i128::from(due) - i128::from(peak);
        if true_run < bound {
            return Err(format!(
                "note {n}'s timed job ran at true wall {true_run} ns, {} ns before its due time \
                 {due} ns less the clock's peak offset {} ns up to its arrival",
                bound - true_run,
                peak
            ));
        }
    }
    Ok(())
}

#[test]
fn a_timed_job_never_runs_before_its_due_time_in_true_time() {
    charpente_sim::run_universes_swarm_with!(
        0x7A_5001,
        TIMED_UNIVERSES,
        timed_axes,
        timed_universe,
        require: ["clock:downtime", "timed:checked"],
        floor: [("clock:downtime", TIMED_DOWNTIME_FLOOR)]
    );
}

/// An outage that opens at its host's `call`-th call and refuses it.
fn refuses(call: u32, length: Duration) -> Option<Outage> {
    Some(Outage {
        call: call.try_into().unwrap(),
        lands: false,
        length,
    })
}

/// An outage refuses every call to its one host for its whole window, whether
/// or not the tail has quiesced the outbound faults, and the host answers
/// again when the window ends. Two hosts, so the one that is refused is the
/// drawn one and the other is the control. Seed 0xD7_0A01 is arbitrary: the
/// test finds the drawn host by probing during the window and asserts it is
/// exactly one of the two.
#[test]
fn an_outage_refuses_every_call_to_its_host_through_the_quiesce() {
    fn call(host: &'static str, n: u8) -> OutboundCall {
        OutboundCall {
            host,
            method: HttpMethod::Post,
            path: "/x".into(),
            headers: Vec::new(),
            body: vec![n],
            key: CallKey::from_bytes([n; 16]),
        }
    }
    let ok = |_: &OutboundCall| OutboundReply {
        status: 200,
        headers: Vec::new(),
        body: Vec::new(),
    };
    let mut cfg = FaultConfig::none();
    // Each host is called once before 20 s, so the drawn one's second call,
    // at 20 s, opens the window: [20 s, 80 s) of virtual time.
    cfg.outbound_outage = refuses(2, Duration::from_secs(60));
    let sim = Sim::with_faults(0xD7_0A01, cfg);
    sim.remote("a.test", charpente_sim::outbound::from_fn(ok));
    sim.remote("b.test", charpente_sim::outbound::from_fn(ok));
    let ob = sim.outbound(&["a.test", "b.test"]).unwrap();
    // One call; Ok(status) or the transport error's kind.
    let try_call = |host: &'static str, n: u8| -> Result<u16, io::ErrorKind> {
        ob.start(u64::from(n), call(host, n)).unwrap();
        let (token, result) = ob
            .poll()
            .expect("a fault-free-latency call completes at once");
        assert_eq!(token, u64::from(n));
        result.map(|r| r.status).map_err(|e| e.kind())
    };
    // Before the window: both hosts answer. (The pick happens at this call.)
    assert_eq!(try_call("a.test", 1), Ok(200));
    assert_eq!(try_call("b.test", 2), Ok(200));
    sim.clock().sleep(Duration::from_secs(20));
    let during: Vec<_> = ["a.test", "b.test"]
        .into_iter()
        .map(|h| (h, try_call(h, 3)))
        .collect();
    let refused: Vec<_> = during.iter().filter(|(_, r)| r.is_err()).collect();
    assert_eq!(
        refused.len(),
        1,
        "exactly the drawn host is refused: {during:?}"
    );
    let (down, _) = *refused[0];
    let up = if down == "a.test" { "b.test" } else { "a.test" };
    assert_eq!(refused[0].1, Err(io::ErrorKind::ConnectionRefused));
    assert_eq!(try_call(up, 4), Ok(200));
    // The tail's quiesce ends every roll, and the outage goes on.
    sim.quiesce_outbound_faults();
    assert_eq!(try_call(down, 5), Err(io::ErrorKind::ConnectionRefused));
    sim.clock().sleep(Duration::from_secs(40));
    assert_eq!(try_call(down, 6), Err(io::ErrorKind::ConnectionRefused));
    assert_eq!(try_call(up, 7), Ok(200));
    // Past the window's end it answers again.
    sim.clock().sleep(Duration::from_secs(20));
    assert_eq!(try_call(down, 8), Ok(200));
    // Three refused calls (probe, after quiesce, late in the window).
    assert_eq!(sim.coverage().get("fault:outbound_outage"), Some(&3));
}

/// The window is [start, start + length), where its start is its opening
/// call's: that call is refused, and one at exactly the end is answered.
#[test]
fn an_outage_window_is_closed_at_its_start_and_open_at_its_end() {
    let mut cfg = FaultConfig::none();
    cfg.outbound_outage = refuses(2, Duration::from_secs(60));
    let sim = Sim::with_faults(0xD7_0A02, cfg);
    sim.remote(
        "a.test",
        charpente_sim::outbound::from_fn(|_: &OutboundCall| OutboundReply {
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        }),
    );
    let ob = sim.outbound(&["a.test"]).unwrap();
    let try_call = |n: u8| {
        ob.start(
            u64::from(n),
            OutboundCall {
                host: "a.test",
                method: HttpMethod::Post,
                path: "/x".into(),
                headers: Vec::new(),
                body: vec![n],
                key: CallKey::from_bytes([n; 16]),
            },
        )
        .unwrap();
        ob.poll()
            .expect("answers at once")
            .1
            .map(|r| r.status)
            .map_err(|e| e.kind())
    };
    sim.clock()
        .sleep(Duration::from_secs(10) - Duration::from_nanos(1));
    assert_eq!(try_call(1), Ok(200), "one nanosecond before the start");
    sim.clock().sleep(Duration::from_nanos(1));
    assert_eq!(
        try_call(2),
        Err(io::ErrorKind::ConnectionRefused),
        "exactly the start"
    );
    sim.clock()
        .sleep(Duration::from_secs(60) - Duration::from_nanos(1));
    assert_eq!(
        try_call(3),
        Err(io::ErrorKind::ConnectionRefused),
        "one nanosecond before the end"
    );
    sim.clock().sleep(Duration::from_nanos(1));
    assert_eq!(try_call(4), Ok(200), "exactly the end");
}

// ------------------------------------------- the tail settles outbound work
//
// 0.5.0 spec §5 E: once its horizon has passed, `recover` runs on until every
// outbound job is Done, Dead or not yet due, under a cap; since 2026-11-28 a
// re-issue is waited for however late it is due. Every test here runs
// under `FaultConfig::none()`, at most with the outage axis or a fixed latency
// on, from virtual time 0, so the seed only names the universe: nothing here
// draws a fault.

const HOUR: Duration = Duration::from_secs(3600);

/// No per-call fault, and every call to the app's one host refused from its
/// first for `length`.
fn outage(length: Duration) -> FaultConfig {
    FaultConfig {
        outbound_outage: refuses(1, length),
        ..FaultConfig::none()
    }
}

fn post_to(key: &IdempotencyKey, n: u64) -> Call {
    Call::post("/x")
        .header("idempotency-key", key.as_str())
        .form(&[("n", n.to_string())])
}

fn settled(host: &str, reply: &Reply) -> Result<(), JobError> {
    match reply.status() {
        200 => Ok(()),
        s => Err(JobError::app(format!("{host} answered {s}"))),
    }
}

/// Twelve attempts on the default 30 s backoff: past a 4 h outage, so it
/// ends Done.
#[job(global, retain_dead, outbound = "slow.test", retry(max = 12))]
struct Patient {
    n: u64,
}

impl Patient {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("slow.test", &reply)
    }
}

/// The default policy, five attempts over 450 s: a 4 h outage exhausts it,
/// so it ends Dead.
#[job(global, retain_dead, outbound = "slow.test")]
struct Brief {
    n: u64,
}

impl Brief {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("slow.test", &reply)
    }
}

#[route(POST "/slow/:id", public)]
fn enqueue_slow(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Patient { n: id.raw() });
    tx.enqueue(Brief { n: id.raw() });
    Ok(id)
}

fn slow_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![enqueue_slow])
    .mount_jobs(jobs![Patient, Brief])
    .outbound(Host::new("slow.test")))
}

/// Each outbound row as (name, status, attempts), in id order.
fn outbound_rows(snap: &Snapshot) -> Vec<(String, JobStatus, u32)> {
    snap.scan::<JobRow>()
        .unwrap()
        .into_iter()
        .filter(|row| row.outbound_key.is_some())
        .map(|row| (row.name, row.status, row.attempts))
        .collect()
}

#[test]
fn the_tail_extends_until_retries_finish_or_die() {
    let sim = Sim::with_faults(0xD7_0B01, outage(4 * HOUR));
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("slow.test", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, slow_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/slow/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(60))
        .unwrap()
        .expect("the fault-free tail boots");
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    assert_eq!(
        outbound_rows(&snap),
        [
            ("Patient".to_string(), JobStatus::Done, 9),
            ("Brief".to_string(), JobStatus::Dead, 5),
        ],
        "Patient's tenth call, at 15 330 s, is past the outage and answered; Brief's five \
         are all refused"
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "only Patient's last call got through"
    );
    assert!(
        sim.now().as_nanos() >= (4 * HOUR).as_nanos() as u64,
        "the tail ran past the outage: {:?}",
        sim.now()
    );
    // The tail's own 60 s run makes the attempt at 30 s. The outage lasts
    // to 14 400 s, so the first extension reaches its end plus the 30 s
    // timeout plus 1 s: the attempts at 90, 210, 450, 930, 1890, 3810 and
    // 7650 s are refused inside it, and Brief dies at 450 s. Patient's next
    // is due at 15 330 s, past that reach, so a second extension runs to it.
    // Before the outage's end counted (0.5.0 Task 11 fix round 1, ruling
    // R-12) this took 8, one a retry.
    assert_eq!(
        recovered.extensions, 2,
        "far inside the cap of {TAIL_SETTLE_CAP}"
    );
    assert_eq!(
        recovered.wall,
        sim.true_wall(),
        "no clock fault, so the node's wall is true time"
    );
    assert_eq!(outbound_settles_by_horizon(&snap, recovered.wall), Ok(()));
    assert_eq!(sim.coverage().get("dead:Brief"), Some(&1));
    assert_eq!(sim.coverage().get("dead:Patient"), None);
}

/// A pure job on the default policy fails once, so a hook-made chain must
/// reach a remote to end; `n` counts the chain's links.
#[job(global, on_dead, outbound = "chain.test")]
struct Renew {
    n: u64,
}

impl Renew {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("chain.test", &reply)
    }

    /// Review Focus 1: a fresh job, under a fresh key, on every Dead.
    fn on_dead(self, tx: &mut Tx, _dead: charpente::Dead<Self>) -> Result<(), JobError> {
        tx.enqueue(Renew { n: self.n + 1 });
        Ok(())
    }
}

/// The same chain made by re-issuing at once, as GUIDE §6's example does
/// later: one key and one request down the chain, each link at attempt 0.
#[job(global, on_dead, outbound = "chain.test")]
struct Resend {
    n: u64,
}

impl Resend {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("chain.test", &reply)
    }

    fn on_dead(self, tx: &mut Tx, dead: charpente::Dead<Self>) -> Result<(), JobError> {
        tx.reissue_after(Duration::ZERO, dead);
        Ok(())
    }
}

#[route(POST "/chain/:id", public)]
fn start_chains(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Renew { n: 0 });
    tx.enqueue(Resend { n: id.raw() });
    Ok(id)
}

fn chain_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![start_chains])
    .mount_jobs(jobs![Renew, Resend])
    .outbound(Host::new("chain.test")))
}

#[test]
fn a_hook_that_reenqueues_on_every_dead_ends_with_the_outage() {
    let sim = Sim::with_faults(0xD7_0B02, outage(4 * HOUR));
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("chain.test", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, chain_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/chain/7"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(60))
        .unwrap()
        .expect("the fault-free tail boots");
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    let rows = snap.scan::<JobRow>().unwrap();
    for name in ["Renew", "Resend"] {
        let chain: Vec<&JobRow> = rows.iter().filter(|r| r.name == name).collect();
        let (last, dead) = chain.split_last().expect("the chain has a link");
        assert_eq!(
            last.status,
            JobStatus::Done,
            "{name}'s last link is answered"
        );
        assert!(
            dead.iter()
                .all(|r| r.status == JobStatus::Dead && r.attempts == 5),
            "{name}: every link before the last died after five attempts"
        );
        // A link lasts 450 s: link k's fifth attempt is at 450 (k + 1) s, so
        // links 0 to 30 die inside the 14 400 s outage, and link 31's fifth,
        // at exactly 14 400 s, where the window opens again, is answered.
        assert_eq!(dead.len(), 31, "{name}: links that died in the outage");
        assert_eq!(
            last.attempts, 4,
            "{name}'s last link: four refused, then answered"
        );
        assert_eq!(
            sim.coverage().get(format!("dead:{name}").as_str()),
            Some(&31),
            "{name}: one dead:<name> mark per Dead row"
        );
    }
    let keys = |name: &str| -> std::collections::BTreeSet<[u8; 16]> {
        rows.iter()
            .filter(|r| r.name == name)
            .map(|r| r.outbound_key.unwrap())
            .collect()
    };
    assert_eq!(
        keys("Renew").len(),
        32,
        "every fresh link mints its own key"
    );
    assert_eq!(
        keys("Resend").len(),
        1,
        "a re-issue keeps the dead job's key"
    );
    let deliveries = sim.outbound_deliveries();
    assert_eq!(
        deliveries.len(),
        2,
        "only each chain's last call got through"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(
        deliveries
            .iter()
            .all(|d| d.at >= (4 * HOUR).as_nanos() as u64),
        "each chain ended with the outage, not before: {deliveries:?}"
    );
    // One extension, to the outage's end plus the 30 s timeout plus 1 s:
    // both chains run all 32 links inside it, and end with the outage. Before
    // the outage's end counted (ruling R-12) this took 96, three a link.
    assert_eq!(
        recovered.extensions, 1,
        "inside the cap of {TAIL_SETTLE_CAP}"
    );
    assert_eq!(keys_are_per_effect(&snap), Ok(()));
    assert_eq!(outbound_settles_by_horizon(&snap, recovered.wall), Ok(()));
}

/// outbound-fixture's `ChargeOrder` policy, eight attempts backing off 0.5 s
/// doubling (63.5 s in all), each with a 2 s timeout, and a fresh job on
/// every Dead: a link a minute through a 4 h outage.
#[job(
    global,
    on_dead,
    outbound = "hasty.test",
    retry(max = 8, backoff = "500ms"),
    timeout = "2s"
)]
struct Hasty {
    n: u64,
}

impl Hasty {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("hasty.test", &reply)
    }

    fn on_dead(self, tx: &mut Tx, _dead: charpente::Dead<Self>) -> Result<(), JobError> {
        tx.enqueue(Hasty { n: self.n + 1 });
        Ok(())
    }
}

#[route(POST "/hasty/:id", public)]
fn start_hasty(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Hasty { n: id.raw() });
    Ok(id)
}

fn hasty_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![start_hasty])
    .mount_jobs(jobs![Hasty])
    .outbound(Host::new("hasty.test")))
}

#[test]
fn a_short_policy_chain_ends_with_the_outage_inside_the_cap() {
    // Ruling R-12: while the drawn outage lasts, an extension reaches its
    // end. Without that, each extension covers only the backoffs that fit in
    // the 2 s timeout plus 1 s, about five a 63.5 s link, and this chain ran
    // into the cap at link 52 of 227 (its job 52, at attempt 3).
    let sim = Sim::with_faults(0xD7_0B05, outage(4 * HOUR));
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("hasty.test", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, hasty_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/hasty/0"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(60))
        .unwrap()
        .expect("the fault-free tail boots");
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    let chain = outbound_rows(&snap);
    let (last, dead) = chain.split_last().expect("the chain has a link");
    // Link k's eighth attempt is at 63.5 (k + 1) s, so links 0 to 225 die
    // inside the 14 400 s outage, and link 226's eighth, at 14 414.5 s, is
    // answered.
    assert_eq!(dead.len(), 226, "links that died in the outage");
    assert!(
        dead.iter()
            .all(|(_, status, attempts)| *status == JobStatus::Dead && *attempts == 8),
        "every link before the last died after eight attempts"
    );
    assert_eq!(
        last,
        &("Hasty".to_string(), JobStatus::Done, 7),
        "the last link: seven refused, then answered"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(
        sim.outbound_deliveries()
            .iter()
            .all(|d| d.at >= (4 * HOUR).as_nanos() as u64),
        "the chain ended with the outage, not before"
    );
    // The first extension reaches the outage's end plus 3 s, where link
    // 226's eighth attempt is still 11.5 s off; the second runs to it.
    assert_eq!(
        recovered.extensions, 2,
        "inside the cap of {TAIL_SETTLE_CAP}"
    );
    assert_eq!(sim.coverage().get("dead:Hasty"), Some(&226));
    assert_eq!(outbound_settles_by_horizon(&snap, recovered.wall), Ok(()));
}

/// `Brief`, enqueued three days out.
#[route(POST "/remind/:id", public)]
fn remind_later(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue_after(Duration::from_secs(3 * 86_400), Brief { n: id.raw() });
    Ok(id)
}

fn remind_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![remind_later])
    .mount_jobs(jobs![Brief])
    .outbound(Host::new("slow.test")))
}

#[test]
fn a_delayed_outbound_job_is_not_waited_for() {
    // 0xD7_0B06 with no faults at all: the case is the stop rule, which no
    // fault touches. A row with no attempt made and a due time past the wall
    // is not yet due, so the tail does not run three days to reach it.
    let sim = Sim::with_faults(0xD7_0B06, FaultConfig::none());
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("slow.test", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, remind_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/remind/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(60))
        .unwrap()
        .expect("the fault-free tail boots");
    assert_eq!(
        recovered.extensions, 0,
        "a delayed row keeps nothing running"
    );
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    assert_eq!(
        outbound_rows(&snap),
        [("Brief".to_string(), JobStatus::Pending, 0)]
    );
    let row = snap.scan::<JobRow>().unwrap().remove(0);
    assert!(
        row.due_at.saturating_duration_since(recovered.wall) > Duration::from_secs(2 * 86_400),
        "the row is due days after the tail ended: due {}, wall {}",
        row.due_at,
        recovered.wall
    );
    assert!(
        sim.now().as_nanos() < Duration::from_secs(120).as_nanos() as u64,
        "the tail stopped minutes in, not at the row's due time: {:?}",
        sim.now()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(outbound_settles_by_horizon(&snap, recovered.wall), Ok(()));
}

/// GUIDE §6's re-issue, an hour after each Dead, on the default policy.
#[job(global, on_dead, outbound = "later.test")]
struct Later {
    n: u64,
}

impl Later {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("later.test", &reply)
    }

    fn on_dead(self, tx: &mut Tx, dead: charpente::Dead<Self>) -> Result<(), JobError> {
        tx.reissue_after(HOUR, dead);
        Ok(())
    }
}

#[route(POST "/later/:id", public)]
fn start_later(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Later { n: id.raw() });
    Ok(id)
}

fn later_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![start_later])
    .mount_jobs(jobs![Later])
    .outbound(Host::new("later.test")))
}

#[test]
fn a_re_issue_scheduled_later_is_waited_for() {
    // A re-issue is the dead job's own effect, still owed, where a delayed
    // job is new work: the tail runs on to it. Until 2026-11-28 the tail
    // stopped at the chain's fifth link, Pending and not yet due, and the
    // effect never happened in the run (an outside agent's 0.7.0 follow-up).
    let sim = Sim::with_faults(0xD7_0B09, outage(4 * HOUR));
    let calls = Arc::new(AtomicU64::new(0));
    sim.remote("later.test", Counting(Arc::clone(&calls)));
    let drive = Drive::new(&sim, later_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/later/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let recovered = drive
        .recover(&phase, Duration::from_secs(60))
        .unwrap()
        .expect("the fault-free tail boots");
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    let chain = outbound_rows(&snap);
    let (last, dead) = chain.split_last().expect("the chain has a link");
    // A link lasts 450 s and the next is due an hour after its Dead: links
    // die at 450, 4 500, 8 550 and 12 600 s, inside the 14 400 s outage, and
    // the fifth, due at 16 200 s, is past it.
    assert_eq!(
        last,
        &("Later".to_string(), JobStatus::Done, 0),
        "the fifth link is answered at its first attempt"
    );
    assert_eq!(dead.len(), 4, "links that died in the outage");
    assert!(
        dead.iter()
            .all(|(_, status, attempts)| *status == JobStatus::Dead && *attempts == 5),
        "every link before the last died after five attempts"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let deliveries = sim.outbound_deliveries();
    assert_eq!(deliveries.len(), 1, "one effect, delivered once");
    assert!(
        deliveries[0].at >= (4 * HOUR).as_nanos() as u64,
        "the chain ended after the outage: {deliveries:?}"
    );
    // The first extension reaches the outage's end plus 31 s, with the fifth
    // link still 1 769 s off; the second runs to it.
    assert_eq!(
        recovered.extensions, 2,
        "inside the cap of {TAIL_SETTLE_CAP}"
    );
    assert_eq!(sim.coverage().get("dead:Later"), Some(&4));
    assert_eq!(keys_are_per_effect(&snap), Ok(()));
    assert_eq!(outbound_settles_by_horizon(&snap, recovered.wall), Ok(()));
}

/// `Later` against a remote that never answers 200: each link dies and
/// re-issues an hour on, forever.
#[job(global, on_dead, outbound = "never.test")]
struct Forever {
    n: u64,
}

impl Forever {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("never.test", &reply)
    }

    fn on_dead(self, tx: &mut Tx, dead: charpente::Dead<Self>) -> Result<(), JobError> {
        tx.reissue_after(HOUR, dead);
        Ok(())
    }
}

#[route(POST "/forever/:id", public)]
fn start_forever(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Forever { n: id.raw() });
    Ok(id)
}

#[test]
fn a_re_issue_chain_that_never_ends_fails_at_the_cap() {
    // No fault: the remote's model answers 503 to every call, so the chain
    // never settles. Waiting for a re-issue must not turn into waiting
    // forever, or stopping quietly with the effect still owed.
    let sim = Sim::with_faults(0xD7_0B0A, FaultConfig::none());
    sim.remote("never.test", Unanswering);
    let drive = Drive::new(&sim, |sim: &Sim| {
        Ok(App::open(
            Box::new(sim.disk()),
            Schema::new().table::<Note>(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )?
        .mount(routes![start_forever])
        .mount_jobs(jobs![Forever])
        .outbound(Host::new("never.test")))
    });
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/forever/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let Err(err) = drive.recover(&phase, Duration::from_secs(60)) else {
        panic!(
            "a chain that never settles fails the run; recover returned Ok, with the \
             chain at {:?}",
            sim.now()
        );
    };
    assert!(
        err.starts_with(&format!(
            "Drive::recover: the tail ran {TAIL_SETTLE_CAP} extensions past its horizon and \
             outbound job "
        )) && err.contains("(\"Forever\")")
            && err.ends_with(
                "give the job, and the chain its on_dead hook makes, a retry policy that ends"
            ),
        "{err}"
    );
}

#[test]
fn the_tail_judges_due_at_the_kernels_held_wall() {
    // 0xD7_0B07 with no faults: the case is built. Each build stamps an API
    // key 30 s ahead of the clock, inside the 60 s tolerance, so the tail's
    // kernel opens without a refusal and holds its wall at the key's time,
    // above the clock's reading for the whole 1 s tail. A job due in that
    // gap is due to the kernel, so the tail judges at the hold (ruling R-14).
    let sim = Sim::with_faults(0xD7_0B07, FaultConfig::none());
    let ahead = Cell::new(0u64);
    let drive = Drive::new(&sim, |sim: &Sim| {
        let mut app = notes(sim)?;
        ahead.set(sim.clock().wall().as_nanos() + 30_000_000_000);
        app.transact_for_tests(|tx| {
            tx.put(&ApiKey {
                id: Id::from_raw(1),
                key_hash: String::new(),
                subject: "ahead".to_string(),
                created_at: WallTime::from_nanos(ahead.get()),
            });
            Ok::<(), io::Error>(())
        })
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
        Ok(app)
    });
    let phase = Phase {
        requests: vec![post(1)],
        answers: vec![None],
    };
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("a key inside the tolerance opens without a refusal");
    assert_eq!(sim.coverage().get("restart:process"), None, "no wait-out");
    assert_eq!(
        recovered.wall,
        WallTime::from_nanos(ahead.get()),
        "the tail ended at the kernel's held wall"
    );
    assert!(
        recovered.wall > sim.clock().wall(),
        "the hold sits above the clock: {} against {}",
        recovered.wall,
        sim.clock().wall()
    );
}

/// Never answers inside a call's 1 s timeout: every reply is drawn 20 s
/// after its call (10 s each way, below), and it would be a 503 anyway.
struct Unanswering;

impl Remote for Unanswering {
    fn handle(&mut self, _call: &OutboundCall, _rng: &mut Rng) -> OutboundReply {
        OutboundReply {
            status: 503,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

/// `Unanswering`, counting the calls that reach it. The cap bounds the
/// tail's work, so past `bound` calls the tail has run on without one, and
/// the model stops the test with that rather than let it spin.
struct Capped {
    calls: u64,
    bound: u64,
}

impl Remote for Capped {
    fn handle(&mut self, call: &OutboundCall, rng: &mut Rng) -> OutboundReply {
        self.calls += 1;
        assert!(
            self.calls <= self.bound,
            "the tail made {} calls to {}, more than {TAIL_SETTLE_CAP} extensions of a \
             never-settling job make: it did not stop at its cap",
            self.calls,
            call.host
        );
        Unanswering.handle(call, rng)
    }
}

/// Retries without backoff, effectively forever: each attempt is a 1 s
/// timeout, so virtual time moves and no due time grows.
#[job(
    global,
    retain_dead,
    outbound = "stuck.test",
    retry(max = 4000000000, backoff = "0ms"),
    timeout = "1s"
)]
struct Stuck {
    n: u64,
}

impl Stuck {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("stuck.test", &reply)
    }
}

/// `Stuck` on the default 30 s backoff: its doubling wait puts its due time
/// past the year 2262 by its 29th attempt, and at the end of the u64 range
/// soon after.
#[job(
    global,
    retain_dead,
    outbound = "stuck.test",
    retry(max = 4000000000),
    timeout = "1s"
)]
struct Doubling {
    n: u64,
}

impl Doubling {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(post_to(key, self.n)))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        settled("stuck.test", &reply)
    }
}

#[route(POST "/stuck/:id", public)]
fn enqueue_stuck(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Stuck { n: id.raw() });
    Ok(id)
}

#[route(POST "/doubling/:id", public)]
fn enqueue_doubling(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Doubling { n: id.raw() });
    Ok(id)
}

fn stuck_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![enqueue_stuck, enqueue_doubling])
    .mount_jobs(jobs![Stuck, Doubling])
    .outbound(Host::new("stuck.test")))
}

/// Runs `path` through a phase and the tail on a sim where every call is
/// answered too late, and hands back the tail's error.
fn never_settles(seed: u64, path: &str) -> (Sim, String) {
    let sim = Sim::with_faults(
        seed,
        FaultConfig {
            outbound_latency: (Duration::from_secs(10), Duration::from_secs(10)),
            ..FaultConfig::none()
        },
    );
    sim.remote(
        "stuck.test",
        Capped {
            calls: 0,
            bound: 4 * u64::from(TAIL_SETTLE_CAP),
        },
    );
    let drive = Drive::new(&sim, stuck_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, path))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let err = drive
        .recover(&phase, Duration::from_secs(5))
        .err()
        .expect("a job that never settles fails the tail");
    drop(drive);
    (sim, err)
}

#[test]
fn a_tail_that_cannot_settle_fails_by_name_at_the_cap() {
    // Two attempts an extension, each a 1 s timeout with no backoff.
    let (_sim, err) = never_settles(0xD7_0B03, "/stuck/1");
    assert_eq!(
        err,
        "Drive::recover: the tail ran 256 extensions past its horizon and outbound job 0 \
         (\"Stuck\") is still Pending at attempt 518 — an outbound job settles, retries to \
         Dead, or waits for a later due time; this one did none of them within the cap of \
         256, so fix the model of the host it calls, or give the job, and the chain its on_dead \
         hook makes, a retry policy that ends"
    );
    // A due time doubling toward the end of the u64 range: no run goes past
    // the year 2262, so the clock never overflows and the kernel never spins
    // on a due time pinned at the range's end, and the tail still fails by
    // name.
    // Attempt 28's retry is due in the year 2281. The 28th extension runs
    // to the limit, and a 29th could reach no further, so the tail fails
    // there, by the limit's own text naming the due time and the fix (final
    // review M-2), rather than run 228 extensions that do nothing over a
    // store of 86 000-odd daily sweep rows. Without the limit the kernel
    // stops at the range's end on the sweep's overflow ("next slot after …
    // overflows u64 nanos").
    let (sim, err) = never_settles(0xD7_0B04, "/doubling/1");
    assert_eq!(
        err,
        "Drive::recover: outbound job 0 (\"Doubling\") is still Pending at attempt 28, due \
         2281-03-11T18:07:58.000Z, and the tail ran 28 extensions, the last to the year 2262, \
         past which it does not run — a due time that far out means the job's retry backoff \
         grew past the year 2262, so no run reaches its next attempt; give the job a retry \
         policy that ends, a retry(max = …) small enough that it reaches Dead"
    );
    assert!(
        sim.true_wall().as_nanos() < u64::MAX / 2,
        "the tail stopped short of the year 2262: {}",
        sim.true_wall()
    );
}

/// An extension whose reach meets the limit to the nanosecond runs to the
/// limit, so the tail fails after it, by the limit's text, without a second
/// extension that could reach no further (R-21, the mutation sweep's 362:34).
/// The universe is built, not searched: fault-free but for an outage on every
/// call that ends 2 s (the 1 s timeout plus the 1 s slack) before the limit,
/// so the one extension's reach, the outage's remaining length plus those
/// 2 s, equals the limit exactly.
#[test]
fn a_tail_whose_reach_meets_the_limit_exactly_fails_after_one_extension() {
    let end = u64::MAX / 2 - charpente_sim::SIM_WALL_BASE_NANOS - 2_000_000_000;
    let sim = Sim::with_faults(
        0xD7_0B05,
        FaultConfig {
            outbound_outage: refuses(1, Duration::from_nanos(end)),
            ..FaultConfig::none()
        },
    );
    sim.remote("stuck.test", Unanswering);
    let drive = Drive::new(&sim, stuck_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/doubling/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let err = drive
        .recover(&phase, Duration::from_secs(5))
        .err()
        .expect("a job due past the limit fails the tail");
    assert_eq!(
        err,
        "Drive::recover: outbound job 0 (\"Doubling\") is still Pending at attempt 28, due \
         2281-03-11T18:07:30.000Z, and the tail ran 1 extension, the last to the year 2262, past \
         which it does not run — a due time that far out means the job's retry backoff grew past the year \
         2262, so no run reaches its next attempt; give the job a retry policy that ends, a \
         retry(max = …) small enough that it reaches Dead"
    );
    // The one extension ran to the limit: the kernel's last step was the
    // intent sweep's last slot before the year 2262, the latest of its
    // schedules. The POST's record committed at the open, so the first sweep,
    // a retention later, left it (the bound is strict) and the minimum gap
    // (`INTENT_SWEEP_INTERVAL`) set the next an hour on. That one emptied the
    // record, and an empty record sweeps once a day, an hour after each of
    // the daily session sweep's slots. Before the intent sweep existed the
    // last step was the session sweep's last slot, 9_223_286_400_000_000_000.
    assert_eq!(sim.true_wall().as_nanos(), 9_223_290_000_000_000_000);
}

/// The one tally row: how many times `POST /tally/:n` applied, over every n.
#[table(global)]
struct Tally {
    id: Id<Tally>,
    count: u64,
}

/// One row per n that `POST /tally/:n` applied, under the client's own id n:
/// how many times it applied.
#[table(global)]
struct Seen {
    id: Id<Seen>,
    times: u64,
}

/// Retry-unsafe on purpose: every run adds one to the tally, so a re-send the
/// platform does not recognise counts twice.
#[route(POST "/tally/:n", public)]
fn tally(tx: &mut Tx, n: Id<Seen>) -> Result<Id<Seen>, ApiError> {
    let one = Id::<Tally>::from_raw(1);
    let internal = |e: io::Error| ApiError::Internal(e.to_string());
    let count = tx.get(one).map_err(internal)?.map_or(0, |t| t.count) + 1;
    tx.put(&Tally { id: one, count });
    let times = tx.get(n).map_err(internal)?.map_or(0, |s| s.times) + 1;
    tx.put(&Seen { id: n, times });
    Ok(n)
}

fn tally_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Tally>().table::<Seen>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![tally]))
}

const TALLY_UNIVERSES: u64 = 256;

/// Twelve POSTs under the run's faults, then the tail, which re-sends what went
/// unanswered. Every request is a distinct write, so the tally must equal the
/// number of requests answered 200 in the phase or the tail.
fn tally_universe(sim: &mut Sim) -> Result<(), String> {
    // The n's the latest boot found applied: the tail's boot is the last.
    let landed = std::cell::RefCell::new(Vec::<u64>::new());
    let drive = Drive::new(sim, |s: &Sim| {
        let app = tally_app(s)?;
        let seen = app.db().snapshot()?.scan::<Seen>()?;
        *landed.borrow_mut() = seen.iter().map(|s| s.id.raw()).collect();
        Ok(app)
    });
    let requests: Vec<(Duration, Request)> = (1..=12u64)
        .map(|n| {
            (
                Duration::from_millis(n),
                Request::new(Method::Post, format!("/tally/{n}")),
            )
        })
        .collect();
    let phase = drive.faulted_phase(&requests, Duration::from_secs(1))?;
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(1))? else {
        return Ok(());
    };
    let snap = recovered
        .kernel
        .app()
        .db()
        .snapshot()
        .map_err(|e| e.to_string())?;
    let got = snap
        .get::<Tally>(Id::from_raw(1))
        .map_err(|e| e.to_string())?
        .map_or(0, |t| t.count);
    let want = (0..requests.len())
        .filter(|&i| phase.status(i) == Some(200) || recovered.status(i) == Some(200))
        .count() as u64;
    for i in 0..requests.len() {
        let n = i as u64 + 1;
        if recovered.status(i).is_some() && landed.borrow().contains(&n) {
            sim.cover("tally:resent-landed");
        }
    }
    // The tally and the Seen rows commit together, so a Seen row applied
    // twice is the double apply, which nothing excuses.
    let seen = snap.scan::<Seen>().map_err(|e| e.to_string())?;
    if let Some(twice) = seen.iter().find(|s| s.times > 1) {
        return Err(format!(
            "tally is {got} but {want} distinct writes landed: a re-sent POST /tally/{} \
             applied twice",
            twice.id.raw()
        ));
    }
    // The tail answers every re-send, a replay included, so each write ends
    // answered 200 somewhere; a 4xx here is the kernel refusing a stamp.
    if let Some(i) = (0..requests.len())
        .find(|&i| phase.status(i) != Some(200) && recovered.status(i) != Some(200))
    {
        return Err(format!(
            "POST /tally/{} was answered {:?} in the phase and {:?} in the tail, not 200: \
             each write is its own intent and ends answered once",
            i + 1,
            phase.status(i),
            recovered.status(i)
        ));
    }
    // A shortfall is an acked write lost. Each write is its own Seen row, so
    // a missing one is excused only where recovery cut that request's own
    // commit (`Recovered::excuse_absence`), and the tally then counts the
    // writes still there.
    let mut want = want;
    for i in 0..requests.len() {
        let n = i as u64 + 1;
        if seen.iter().any(|s| s.id.raw() == n) {
            continue;
        }
        if !recovered.excuse_absence(i, format!("Seen {n} and its tally increment")) {
            return Err(format!(
                "POST /tally/{n} was answered 200, but its write is not in the store and \
                 nothing excuses its absence: the Seen rows are {:?}",
                seen.iter().map(|s| s.id.raw()).collect::<Vec<_>>()
            ));
        }
        sim.cover("tally:loss-excused");
        want -= 1;
    }
    if got != want {
        return Err(format!(
            "tally is {got} but {want} distinct writes landed, and none applied twice: the \
             Seen rows are {:?}",
            seen.iter().map(|s| s.id.raw()).collect::<Vec<_>>()
        ));
    }
    Ok(())
}

/// A write whose reply was lost lands once, however `Drive` re-sends it: the
/// tail's re-send carries the intent id the phase's copy carried, so the
/// kernel answers it from the record (GUIDE §5, "Retry-safe writes"). The
/// requirement is the case this oracle exists for: a re-send of a write the
/// tail's boot found already applied.
#[test]
fn a_resent_write_applies_once_under_drive() {
    charpente_sim::run_universes_swarm!(
        TALLY_UNIVERSES,
        tally_universe,
        require: ["tally:resent-landed"]
    );
}

/// Seed `0x9fd85b51a6bbe687`, the universe `a_resent_write_applies_once_under_drive`
/// failed on before `Drive` stamped its writes: "tally is 13 but 12 distinct
/// writes landed: a re-sent POST /tally/1 applied twice". Write errors answer
/// all twelve of the phase's requests with a fallout 500, but the crash
/// applies POST /tally/1's commit, so the tail's boot finds it applied and the
/// tail re-sends it with the rest. Unstamped, the re-send ran again; stamped,
/// the kernel answers it from the record.
#[test]
fn the_universe_that_double_applied_before_stamping_applies_once() {
    const SEED: u64 = 0x9fd8_5b51_a6bb_e687;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);
    if let Err(e) = tally_universe(&mut sim) {
        panic!("seed {SEED:#x}: {e}");
    }
    let coverage = sim.coverage();
    assert_eq!(
        coverage.get("tally:resent-landed").copied(),
        Some(1),
        "the seed's case: the tail re-sends one write its boot found applied: {coverage:?}"
    );
    assert_eq!(
        coverage.get("tally:loss-excused"),
        None,
        "the tally equals the writes answered 200, with nothing excused"
    );
    assert_eq!(sim.gave_up(), None, "the universe reached a verdict");
}

/// `faulted_phase` stamps before the boot, once per write: a POST, PUT, PATCH
/// or DELETE without an `Idempotency-Key` gets 32 hex digits, each its own, a
/// GET and a POST that names its own id are sent as given, and two `Sim`s on
/// one seed stamp the same ids. Seed 0xD7_0000 at rate 0.3 loses every boot of the phase
/// (`boot:exhausted`, as in
/// `a_first_boot_lost_to_fallout_still_reaches_the_tail_and_resends_everything`),
/// so the requests it hands back are the ones `recover` re-sends.
#[test]
fn faulted_phase_stamps_each_write_before_the_boot_and_leaves_gets_and_named_ids() {
    let requests = || {
        [
            post(1),
            Request::new(Method::Get, "/notes/2"),
            post(3).intent("mine"),
            post(4),
            Request::new(Method::Put, "/notes/5"),
            Request::new(Method::Patch, "/notes/6"),
            Request::new(Method::Delete, "/notes/7"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, r)| (Duration::from_millis(i as u64), r))
        .collect::<Vec<_>>()
    };
    let stamped = |seed: u64| {
        let sim = Sim::with_faults(seed, disk_faults(0.3));
        let phase = Drive::new(&sim, notes)
            .faulted_phase(&requests(), Duration::from_secs(1))
            .unwrap();
        let boots_lost = sim.coverage().get("boot:exhausted").copied();
        let keys: Vec<Option<String>> = phase
            .requests
            .iter()
            .map(|r| r.headers.get("idempotency-key").cloned())
            .collect();
        (boots_lost, phase.answers.iter().all(Option::is_none), keys)
    };
    let (boots_lost, empty, keys) = stamped(0xD7_0000);
    assert_eq!(
        (boots_lost, empty),
        (Some(1), true),
        "the seed's case: every boot of the phase lost to fallout"
    );
    let hex = |k: &Option<String>| {
        k.as_ref()
            .is_some_and(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let writes = [0, 3, 4, 5, 6];
    assert!(
        writes.iter().all(|&i| hex(&keys[i])),
        "each POST, PUT, PATCH and DELETE is stamped: {keys:?}"
    );
    let distinct: std::collections::BTreeSet<_> = writes.iter().map(|&i| &keys[i]).collect();
    assert_eq!(
        distinct.len(),
        writes.len(),
        "each write gets its own id: {keys:?}"
    );
    assert_eq!(keys[1], None, "a GET is sent as given");
    assert_eq!(
        keys[2].as_deref(),
        Some("mine"),
        "a write that names its id keeps it"
    );
    assert_eq!(
        stamped(0xD7_0000).2,
        keys,
        "a second Sim on the seed stamps the same ids"
    );
    assert_ne!(stamped(0xD7_0001).2[0], keys[0], "another seed, other ids");
}

// `recover` runs the platform's checks after the tail: `keys_are_per_effect`,
// `calls_have_durable_jobs` and `dead_hooks_succeeded`. Each test below breaks
// one rule with no fault drawn, so the seed only names the universe, and calls
// no check itself: the failure comes through `recover` alone.

/// Returns the same bytes on every draw, so every key an app mints from it is
/// `0707…07`.
struct Constant;

impl Entropy for Constant {
    fn fill(&self, buf: &mut [u8]) {
        buf.fill(7);
    }
}

/// Two mails, for the note and the next one, in one transaction.
#[route(POST "/pair/:id", public)]
fn send_pair(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Mail { note: id });
    tx.enqueue(Mail {
        note: Id::from_raw(id.raw() + 1),
    });
    Ok(id)
}

/// `mailer` opened on `Constant`: the route's two enqueues mint one key.
fn constant_mailer(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(Constant),
        AppConfig::default(),
    )?
    .mount(routes![send_pair])
    .mount_jobs(jobs![Mail])
    .outbound(Host::new("mail.example")))
}

/// Two outbound jobs minted under one key: the app opens on an entropy that
/// returns the same bytes every draw, so the route's two enqueues share a key.
#[test]
fn recover_fails_a_run_whose_two_jobs_share_a_key() {
    // 0xD7_0C00 with no faults: the case is built by the entropy.
    let sim = Sim::with_faults(0xD7_0C00, FaultConfig::none());
    sim.remote("mail.example", Counting(Arc::new(AtomicU64::new(0))));
    let drive = Drive::new(&sim, constant_mailer);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/pair/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let err = drive
        .recover(&phase, Duration::from_secs(60))
        .err()
        .expect("the check fails the run");
    assert!(
        err.starts_with(
            "keys_are_per_effect: jobs 0 and 1 carry the same idempotency key \
             07070707070707070707070707070707"
        ),
        "{err}"
    );
}

/// The notes app, after its phase, with a call to `mail.example` under key
/// `0909…09` that no job carries, started by hand on the run's sim.
fn orphan_call(sim: &Sim) -> (Drive<'_>, Phase) {
    sim.remote("mail.example", Counting(Arc::new(AtomicU64::new(0))));
    let drive = Drive::new(sim, notes);
    let phase = drive
        .faulted_phase(&posts(&[1]), Duration::from_secs(1))
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    sim.outbound(&["mail.example"])
        .unwrap()
        .start(
            0,
            OutboundCall {
                host: "mail.example",
                method: HttpMethod::Post,
                path: "/x".into(),
                headers: vec![],
                body: vec![],
                key: CallKey::from_bytes([9; 16]),
            },
        )
        .unwrap();
    (drive, phase)
}

/// A call reached the remote with a key no job in the store carries.
#[test]
fn recover_fails_a_run_whose_call_has_no_durable_job() {
    // 0xD7_0C01 with no faults: the orphan call is built by hand.
    let sim = Sim::with_faults(0xD7_0C01, FaultConfig::none());
    let (drive, phase) = orphan_call(&sim);
    let err = drive
        .recover(&phase, Duration::from_secs(1))
        .err()
        .expect("the check fails the run");
    assert!(
        err.starts_with(
            "calls_have_durable_jobs: a call to mail.example with key \
             09090909090909090909090909090909 reached the remote"
        ),
        "{err}"
    );
    assert_eq!(
        sim.gave_up(),
        None,
        "no corruption fired, so nothing excuses it"
    );
}

/// The same orphan call where durable corruption is marked as fired: given up,
/// not failed. Constructed: `sim.cover("fault:bit_flip")` stands in for a bit
/// flip that cut the enqueue; the natural seed is the double-charge GOLDEN's
/// 0x11c23979e56d3608.
#[test]
fn recover_gives_up_an_orphan_call_where_corruption_fired() {
    // 0xD7_0C02 with no faults: the orphan call and the corruption mark are
    // built by hand.
    let sim = Sim::with_faults(0xD7_0C02, FaultConfig::none());
    let (drive, phase) = orphan_call(&sim);
    sim.cover("fault:bit_flip");
    assert!(
        drive
            .recover(&phase, Duration::from_secs(1))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sim.gave_up(),
        Some("injected corruption cut an enqueue after its call reached the remote")
    );
    assert!(
        sim.gave_up_detail().is_some_and(|d| d.starts_with(
            "calls_have_durable_jobs: a call to mail.example with key \
             09090909090909090909090909090909 reached the remote"
        )),
        "the give-up carries the check's text: {:?}",
        sim.gave_up_detail()
    );
}

/// Refused by its host, so its one attempt sends it to Dead, and its hook
/// fails: the Dead mark commits alone.
#[job(global, on_dead, outbound = "hapless.test", retry(max = 1))]
struct Hapless {
    note: Id<Note>,
}

impl Hapless {
    fn call(&self, _tx: &Tx, _key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(Call::post("/x")))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        match reply.status() {
            200 => Ok(()),
            _ => Err(JobError::app("hapless.test refused")),
        }
    }

    fn on_dead(self, _tx: &mut Tx, _dead: charpente::Dead<Self>) -> Result<(), JobError> {
        Err(JobError::app("the hook gave up"))
    }
}

#[route(POST "/hapless/:id", public)]
fn start_hapless(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.enqueue(Hapless { note: id });
    Ok(id)
}

fn hapless_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![start_hapless])
    .mount_jobs(jobs![Hapless])
    .outbound(Host::new("hapless.test")))
}

/// An on_dead hook that returns Err: the Dead mark commits alone and the run
/// fails.
#[test]
fn recover_fails_a_run_whose_dead_hook_failed() {
    // 0xD7_0C03 with no faults: the host refuses every call and the hook
    // fails, by the app's own code.
    let sim = Sim::with_faults(0xD7_0C03, FaultConfig::none());
    sim.remote(
        "hapless.test",
        charpente_sim::outbound::from_fn(|_: &OutboundCall| OutboundReply {
            status: 503,
            headers: Vec::new(),
            body: Vec::new(),
        }),
    );
    let drive = Drive::new(&sim, hapless_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/hapless/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    let err = drive
        .recover(&phase, Duration::from_secs(60))
        .err()
        .expect("the check fails the run");
    assert!(
        err.starts_with(
            "dead_hooks_succeeded: job 0 (\"Hapless\") is Dead and its on_dead hook failed"
        ),
        "{err}"
    );
}

/// A Dead job whose hook failed, and an orphan call where durable corruption
/// is marked as fired, in one run: the failure outranks the give-up, so the
/// run fails and is not given up. Constructed, as the give-up test above is.
#[test]
fn recover_fails_a_failed_hook_where_an_orphan_call_would_give_up() {
    // 0xD7_0C04 with no faults: the host refuses every call and the hook
    // fails, by the app's own code; the orphan call and the corruption mark
    // are built by hand.
    let sim = Sim::with_faults(0xD7_0C04, FaultConfig::none());
    sim.remote(
        "hapless.test",
        charpente_sim::outbound::from_fn(|_: &OutboundCall| OutboundReply {
            status: 503,
            headers: Vec::new(),
            body: Vec::new(),
        }),
    );
    let drive = Drive::new(&sim, hapless_app);
    let phase = drive
        .faulted_phase(
            &[(Duration::ZERO, Request::new(Method::Post, "/hapless/1"))],
            Duration::from_secs(1),
        )
        .unwrap();
    assert_eq!(phase.status(0), Some(200));
    sim.outbound(&["hapless.test"])
        .unwrap()
        .start(
            0,
            OutboundCall {
                host: "hapless.test",
                method: HttpMethod::Post,
                path: "/x".into(),
                headers: vec![],
                body: vec![],
                key: CallKey::from_bytes([9; 16]),
            },
        )
        .unwrap();
    sim.cover("fault:bit_flip");
    let err = drive
        .recover(&phase, Duration::from_secs(60))
        .err()
        .expect("the failed hook fails the run");
    assert!(
        err.starts_with(
            "dead_hooks_succeeded: job 0 (\"Hapless\") is Dead and its on_dead hook failed"
        ),
        "{err}"
    );
    assert_eq!(sim.gave_up(), None, "a failure outranks a give-up");
    assert!(
        corruption_fired(&sim)
            && sim
                .outbound_deliveries()
                .iter()
                .any(|d| d.key.as_bytes() == &[9; 16]),
        "the give-up's case held: the orphan call reached the remote where corruption fired"
    );
}

// ------------------------------------------------ an acked request's absence
//
// `Recovered::excuse_absence` against ground truth (spec
// docs/superpowers/specs/2026-11-28-verdict-design.md §7). Each request
// writes a row of its own (`Entry`, id = request number + 1) and the one
// shared row (`Slot`), so an acked request's effect is its own `Entry`,
// present with its value, and nothing in the run writes that `Entry` but a
// re-send of the same request.

#[table(global)]
struct Entry {
    id: Id<Entry>,
    value: String,
}

#[table(global)]
struct Slot {
    id: Id<Slot>,
    value: String,
}

#[route(POST "/write/:id/:value", public)]
fn write_entry(tx: &mut Tx, id: Id<Entry>, value: String) -> Result<Id<Entry>, ApiError> {
    tx.put(&Entry {
        id,
        value: value.clone(),
    });
    tx.put(&Slot {
        id: Id::from_raw(1),
        value,
    });
    Ok(id)
}

/// `write_entry` with a planted wrong-data bug: entry 5 is stored as "wrong".
#[route(POST "/write/:id/:value", public)]
fn write_entry_wrong_five(
    tx: &mut Tx,
    id: Id<Entry>,
    value: String,
) -> Result<Id<Entry>, ApiError> {
    let stored = if id.raw() == 5 {
        "wrong".to_string()
    } else {
        value.clone()
    };
    tx.put(&Entry { id, value: stored });
    tx.put(&Slot {
        id: Id::from_raw(1),
        value,
    });
    Ok(id)
}

fn ledger(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Entry>().table::<Slot>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![write_entry]))
}

fn wrong_five_ledger(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Entry>().table::<Slot>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![write_entry_wrong_five]))
}

fn write_req(entry: u64, value: &str) -> Request {
    Request::new(Method::Post, format!("/write/{entry}/{value}"))
}

const VALUES: [&str; 3] = ["alpha", "bravo", "charlie"];

/// The sweep's twelve writes, 1 ms apart, each beside its `(entry, value)`:
/// values drawn per seed, and request 7 a re-send of request 3 under one
/// intent id, `dup-3`, so a replayed answer is in play.
type Writes = (Vec<(u64, &'static str)>, Vec<(Duration, Request)>);

fn ledger_writes(seed: u64) -> Writes {
    let mut r = Rng::new(seed ^ 0x5_B1CE_1055);
    let mut entries: Vec<(u64, &'static str)> = Vec::new();
    let mut requests = Vec::new();
    for i in 0..12u64 {
        let (entry, value, request) = if i == 7 {
            let (e, v) = entries[3];
            (e, v, write_req(e, v).intent("dup-3"))
        } else {
            let v = VALUES[r.below(3) as usize];
            let request = write_req(i + 1, v);
            let request = if i == 3 {
                request.intent("dup-3")
            } else {
                request
            };
            (i + 1, v, request)
        };
        entries.push((entry, value));
        requests.push((Duration::from_millis(i), request));
    }
    (entries, requests)
}

/// The sweep's per-seed config: the swarm's draw and the extended axes, then
/// both corruption axes forced to a drawn level, so most universes carry
/// corruption.
fn sweep_config(seed: u64) -> FaultConfig {
    let mut cfg = FaultConfig::swarm(&mut Rng::new(seed));
    charpente_sim::sample_extended_fields(seed, &mut cfg);
    let mut c = Rng::new(seed ^ 0xC0_77);
    cfg.bit_flip = [0.0, 0.25, 1.0][c.below(3) as usize];
    cfg.misdirected_write = [0.0, 0.01, 0.05, 0.2][c.below(4) as usize];
    cfg
}

/// Whether either durable-corruption axis fired, read off the coverage keys
/// (test code may read them; a check may not).
fn corruption_fired(sim: &Sim) -> bool {
    let coverage = sim.coverage();
    ["fault:bit_flip", "fault:misdirected_write"]
        .iter()
        .any(|key| coverage.get(*key).copied().unwrap_or(0) > 0)
}

/// What a sweep saw, counted over its universes.
#[derive(Default, Debug)]
struct Sweep {
    universes: u64,
    corruption_fired: u64,
    gave_up: u64,
    failed: std::collections::BTreeMap<String, u64>,
    recovered: u64,
    /// Requests the phase answered 200, each judged.
    acked: u64,
    /// Judged and present with their value, no excuse asked for.
    kept: u64,
    /// Excused and absent.
    excused_absent: u64,
    /// Excused, and present again because the tail re-sent the same-intent
    /// twin, which ran fresh once the cut took the intent record.
    excused_present_by_twin: u64,
    /// Universes in which request 7's answer, replayed from request 3's
    /// record, was excused.
    replay_excused_universes: u64,
    unmapped_replays: u64,
    /// Universes that failed on a present but wrong value, and of those, the
    /// ones where a corruption axis fired: a run the old universe-wide excuse
    /// (a check returning `Ok` wherever durable corruption fired) passed.
    wrong_value_universes: u64,
    wrong_value_universes_where_corruption_fired: u64,
    mismatches: Vec<String>,
}

/// One universe of the ground-truth app: the phase, the tail, and every
/// request the phase answered 200 judged against its own `Entry`.
fn sweep_universe(seed: u64, build: fn(&Sim) -> io::Result<App>, t: &mut Sweep) {
    let (entries, requests) = ledger_writes(seed);
    let sim = Sim::with_faults(seed, sweep_config(seed));
    let drive = Drive::new(&sim, build);
    t.universes += 1;
    let short = |e: &str| e.chars().take(100).collect::<String>();
    let phase = match drive.faulted_phase(&requests, Duration::from_secs(1)) {
        Ok(phase) => phase,
        Err(e) => {
            *t.failed.entry(format!("phase: {}", short(&e))).or_default() += 1;
            return;
        }
    };
    let recovered = drive.recover(&phase, Duration::from_secs(1));
    let fired = corruption_fired(&sim);
    t.corruption_fired += u64::from(fired);
    let recovered = match recovered {
        Ok(Some(recovered)) => recovered,
        Ok(None) => {
            t.gave_up += 1;
            return;
        }
        Err(e) => {
            if e.starts_with("Losses::opened") {
                t.mismatches
                    .push(format!("{seed:#x}: the run failed on the gate: {e}"));
            }
            *t.failed
                .entry(format!("recover: {}", short(&e)))
                .or_default() += 1;
            return;
        }
    };
    t.recovered += 1;
    t.unmapped_replays += sim
        .coverage()
        .get("drive:unmapped-replay")
        .copied()
        .unwrap_or(0);
    let snap = recovered.kernel.app().db().snapshot().unwrap();
    let mut wrong = false;
    let mut excused = vec![false; requests.len()];
    for i in 0..requests.len() {
        if phase.status(i) != Some(200) {
            continue;
        }
        t.acked += 1;
        let (entry, value) = entries[i];
        let row = snap
            .get::<Entry>(Id::from_raw(entry))
            .unwrap()
            .map(|row| row.value);
        excused[i] = recovered.excuse_absence(i, format!("Entry {entry} ({value})"));
        if excused[i] && !fired {
            t.mismatches.push(format!(
                "{seed:#x}: request {i} excused where no corruption fired"
            ));
        }
        // Only a re-send of the same request writes its `Entry` again:
        // request 3's twin (7), or the other way about.
        let twin = match i {
            3 => Some(7),
            7 => Some(3),
            _ => None,
        };
        let twin_resent = twin.is_some_and(|j| recovered.resent[j].is_some());
        match row.as_deref() {
            None if excused[i] => t.excused_absent += 1,
            None => t.mismatches.push(format!(
                "{seed:#x}: request {i} was acked and Entry {entry} is absent, and no excuse \
                 covers it"
            )),
            Some(v) if v == value && !excused[i] => t.kept += 1,
            Some(v) if v == value && twin_resent => t.excused_present_by_twin += 1,
            Some(v) if v == value => t.mismatches.push(format!(
                "{seed:#x}: request {i} was excused, but Entry {entry} holds its value and \
                 nothing re-sent it"
            )),
            Some(v) => {
                wrong = true;
                t.mismatches.push(format!(
                    "{seed:#x}: request {i} was acked and Entry {entry} holds {v:?}, not \
                     {value:?} (excused: {})",
                    excused[i]
                ));
            }
        }
    }
    // Both answered 200, request 7's answer came from request 3's record,
    // so it stands for request 3's commit and the two answers agree.
    if phase.status(3) == Some(200) && phase.status(7) == Some(200) {
        if excused[3] != excused[7] {
            t.mismatches.push(format!(
                "{seed:#x}: request 7 replayed request 3's record, but request 3 is excused: \
                 {} and request 7: {}",
                excused[3], excused[7]
            ));
        }
        t.replay_excused_universes += u64::from(excused[7]);
    }
    if wrong {
        t.wrong_value_universes += 1;
        t.wrong_value_universes_where_corruption_fired += u64::from(fired);
    }
}

fn sweep(runs: u64, base: u64, build: fn(&Sim) -> io::Result<App>) -> Sweep {
    let mut t = Sweep::default();
    for k in 0..runs {
        sweep_universe(base + k, build, &mut t);
    }
    t
}

/// The ground-truth judgement: every request the phase answered 200 is
/// either present with its value or excused, and an excuse is given exactly
/// when recovery cut its commit.
fn judge_against_ground_truth(runs: u64, base: u64) {
    let t = sweep(runs, base, ledger);
    let shown: Vec<&String> = t.mismatches.iter().take(5).collect();
    println!(
        "loss_is_judged_exactly_against_ground_truth: {runs} universes from {base:#x}: \
         {t:#?}"
    );
    assert!(
        t.mismatches.is_empty(),
        "{} mismatches, the first: {shown:#?}",
        t.mismatches.len()
    );
    assert!(
        t.failed.is_empty(),
        "a run failed, which a correct app's never does: {:#?}",
        t.failed
    );
    assert!(t.excused_absent > 0, "no request was excused: {t:#?}");
    assert!(
        t.replay_excused_universes > 0,
        "no replayed answer was excused: {t:#?}"
    );
}

#[test]
fn loss_is_judged_exactly_against_ground_truth() {
    judge_against_ground_truth(1_000, 0x5B1_0000);
}

#[allow(clippy::disallowed_methods)] // a by-hand scan's settings
fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().map_or(default, |v| {
        let v = v.trim();
        match v.strip_prefix("0x") {
            Some(hex) => u64::from_str_radix(hex, 16).unwrap(),
            None => v.parse().unwrap(),
        }
    })
}

/// The same judgement over `SWEEP_RUNS` universes (default 20,000) from
/// `SWEEP_BASE` (default 0x5B10000), run by hand.
#[test]
#[ignore]
fn loss_is_judged_exactly_against_ground_truth_20k() {
    judge_against_ground_truth(
        env_u64("SWEEP_RUNS", 20_000),
        env_u64("SWEEP_BASE", 0x5B1_0000),
    );
}

/// A present but wrong value is never excused: the planted bug stores entry 5
/// as "wrong", and the commit-keyed judgement fails it in runs where
/// corruption fired, which the old universe-wide excuse passed.
#[test]
fn a_wrong_value_is_caught_where_the_old_excuse_passed_it() {
    let t = sweep(1_000, 0x5B1_0000, wrong_five_ledger);
    println!(
        "a_wrong_value_is_caught_where_the_old_excuse_passed_it: {} universes failed on the \
         wrong value, {} of them where a corruption axis fired",
        t.wrong_value_universes, t.wrong_value_universes_where_corruption_fired
    );
    assert!(
        t.wrong_value_universes_where_corruption_fired > 0,
        "no universe where corruption fired failed on the wrong value: {t:#?}"
    );
    assert!(
        t.mismatches
            .iter()
            .all(|m| m.contains("holds \"wrong\", not")),
        "the only mismatches are the planted wrong value: {:#?}",
        t.mismatches.iter().take(5).collect::<Vec<_>>()
    );
}

/// The reviewer's case: bravo then two alphas, bravo acked and cut, both
/// alphas left to the tail, so `Slot` ends alpha.
fn baa_requests() -> Vec<(Duration, Request)> {
    vec![
        (Duration::from_millis(0), write_req(1, "bravo")),
        (Duration::from_millis(1), write_req(2, "alpha")),
        (Duration::from_millis(2), write_req(3, "alpha")),
    ]
}

/// Write and sync errors at 0.3 on the default crash model, with the two
/// corruption axes as given.
fn baa_config(bit_flip: f64, misdirected_write: f64) -> FaultConfig {
    FaultConfig {
        write_error: 0.3,
        sync_error: 0.3,
        bit_flip,
        misdirected_write,
        ..FaultConfig::default()
    }
}

fn slot_of(recovered: &charpente_sim::drive::Recovered) -> Option<String> {
    recovered
        .kernel
        .app()
        .db()
        .snapshot()
        .unwrap()
        .get::<Slot>(Id::from_raw(1))
        .unwrap()
        .map(|slot| slot.value)
}

/// `Some(axis)` when `seed` under `cfg` is the reviewer's case.
fn bravo_alpha_alpha(seed: u64, cfg: FaultConfig) -> Option<&'static str> {
    let sim = Sim::with_faults(seed, cfg);
    let drive = Drive::new(&sim, ledger);
    let phase = drive
        .faulted_phase(&baa_requests(), Duration::from_secs(1))
        .ok()?;
    if shape(&phase.answers) != ["200", "500f", "500f"] {
        return None;
    }
    let recovered = drive.recover(&phase, Duration::from_secs(1)).ok()??;
    if !recovered.excuse_absence(0, "Entry 1 (bravo)")
        || slot_of(&recovered).as_deref() != Some("alpha")
    {
        return None;
    }
    Some(
        if corruption_fired(&sim) && sim.coverage().contains_key("fault:bit_flip") {
            "bit_flip"
        } else {
            "misdirected_write"
        },
    )
}

/// Searches `SWEEP_RUNS` seeds (default 4,000) from `SWEEP_BASE` (default
/// 0xBAA0000) for the reviewer's case and prints each found, to re-pin
/// `bravo_alpha_alpha_reports_only_bravo_lost` when its universes move.
#[test]
#[ignore]
fn search_bravo_alpha_alpha() {
    let runs = env_u64("SWEEP_RUNS", 4_000);
    let base = env_u64("SWEEP_BASE", 0xBAA_0000);
    let mut found = 0;
    for seed in base..base + runs {
        let mut c = Rng::new(seed);
        let cfg = baa_config(
            [0.0, 1.0][c.below(2) as usize],
            [0.0, 0.3][c.below(2) as usize],
        );
        let (bit_flip, misdirected_write) = (cfg.bit_flip, cfg.misdirected_write);
        if let Some(axis) = bravo_alpha_alpha(seed, cfg) {
            found += 1;
            println!(
                "FOUND {seed:#x} via {axis}: bit_flip {bit_flip} misdirected_write \
                 {misdirected_write}"
            );
            if found >= 6 {
                break;
            }
        }
    }
    println!("found {found}");
}

/// The reviewer's case, on two seeds: 0xBAA07D1 cuts bravo with a
/// restart-time bit flip (misdirected writes off), 0xBAA0679 with a
/// misdirected write (bit flips off). Only bravo's request is excused; the
/// alphas went unanswered, so neither is, and `Slot` ends alpha, present
/// without any excuse: a row-keyed excuse would have failed this run.
#[test]
fn bravo_alpha_alpha_reports_only_bravo_lost() {
    for (seed, cfg, axis) in [
        (0xBAA_07D1_u64, baa_config(1.0, 0.0), "fault:bit_flip"),
        (
            0xBAA_0679_u64,
            baa_config(0.0, 0.3),
            "fault:misdirected_write",
        ),
    ] {
        let sim = Sim::with_faults(seed, cfg);
        let drive = Drive::new(&sim, ledger);
        let phase = drive
            .faulted_phase(&baa_requests(), Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            shape(&phase.answers),
            ["200", "500f", "500f"],
            "{seed:#x}: the seed's case: bravo acked, both alphas left to the tail"
        );
        let recovered = drive
            .recover(&phase, Duration::from_secs(1))
            .unwrap()
            .expect("no give-up");
        assert!(
            sim.coverage().contains_key(axis),
            "{seed:#x}: cut by {axis}"
        );
        assert!(
            recovered.excuse_absence(0, "Entry 1 (bravo)"),
            "{seed:#x}: bravo's commit was cut"
        );
        assert!(!recovered.excuse_absence(1, "Entry 2 (alpha)"));
        assert!(!recovered.excuse_absence(2, "Entry 3 (alpha)"));
        let snap = recovered.kernel.app().db().snapshot().unwrap();
        assert_eq!(
            snap.get::<Entry>(Id::from_raw(1)).unwrap().map(|e| e.value),
            None,
            "{seed:#x}: bravo's own row is gone"
        );
        assert_eq!(slot_of(&recovered).as_deref(), Some("alpha"));
        assert_eq!(
            (recovered.status(1), recovered.status(2)),
            (Some(200), Some(200)),
            "{seed:#x}: the tail re-sent both alphas"
        );
        assert_eq!(sim.excused().len(), 1, "{seed:#x}: one excuse, bravo's");
    }
}

/// An excuse names its request: the index asked about, the request's method
/// and path as sent, the sequence number its phase record took, and the
/// check's words. Seed 0xBAA07D1 as above. Sequence 0 is the record
/// `App::open` commits before any request, so bravo's is 1.
#[test]
fn an_excused_absence_is_recorded_with_its_request() {
    let sim = Sim::with_faults(0xBAA_07D1, baa_config(1.0, 0.0));
    let drive = Drive::new(&sim, ledger);
    let phase = drive
        .faulted_phase(&baa_requests(), Duration::from_secs(1))
        .unwrap();
    assert_eq!(
        shape(&phase.answers),
        ["200", "500f", "500f"],
        "the seed's case"
    );
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("no give-up");
    assert_eq!(sim.excused(), Vec::new(), "nothing is excused unasked");
    assert!(recovered.excuse_absence(0, "Entry 0 (bravo)"));
    assert_eq!(
        sim.excused(),
        vec![Excused {
            ack: 0,
            label: "POST /write/1/bravo".to_string(),
            seq: 1,
            missing: "Entry 0 (bravo)".to_string(),
        }]
    );
    assert_eq!(sim.coverage().get("excuse:absence").copied(), Some(1));
}

/// A GET for one note, read-only: it commits nothing.
#[route(GET "/notes/:id", public)]
fn read_note(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    tx.get(id)?.map(|note| note.id).ok_or(ApiError::NotFound)
}

/// What was not lost is never excused, and a `false` records nothing: an
/// acked write that survived, the app's 400, a GET answered 200 with no
/// record, a fallout 500 and an unanswered request. No faults are drawn; the
/// first boot arms a crash `k` disk operations on, searched for the phase
/// that answers each of the five kinds.
#[test]
fn excuse_absence_refuses_what_was_not_lost_and_records_nothing() {
    let requests = [
        (Duration::from_millis(0), post(400)),
        (Duration::from_millis(1), post(1)),
        (
            Duration::from_millis(2),
            Request::new(Method::Get, "/notes/1"),
        ),
        (Duration::from_millis(3), post(2)),
        (Duration::from_millis(4), post(3)),
    ];
    for k in 0..400 {
        let sim = Sim::with_faults(0xD7_E000, FaultConfig::none());
        let boots = Cell::new(0u32);
        let drive = Drive::new(&sim, |sim: &Sim| {
            boots.set(boots.get() + 1);
            if boots.get() == 1 {
                sim.crash_disk_after(k);
            }
            Ok(App::open(
                Box::new(sim.disk()),
                Schema::new().table::<Note>(),
                Box::new(sim.entropy()),
                AppConfig::default(),
            )?
            .mount(routes![add_note, read_note]))
        });
        let phase = drive
            .faulted_phase(&requests, Duration::from_secs(1))
            .unwrap();
        if shape(&phase.answers) != ["400", "200", "200", "500f", "-"] {
            continue;
        }
        println!("the crash {k} disk operations on answers each of the five kinds");
        let recovered = drive
            .recover(&phase, Duration::from_secs(1))
            .unwrap()
            .expect("the fault-free tail boots");
        let snap = recovered.kernel.app().db().snapshot().unwrap();
        assert!(
            snap.get::<Note>(Id::from_raw(1)).unwrap().is_some(),
            "the acked write survived"
        );
        for (i, kind) in [
            "the app's 400",
            "an acked write that survived",
            "a GET answered 200",
            "a fallout 500",
            "an unanswered request",
        ]
        .iter()
        .enumerate()
        {
            assert!(
                !recovered.excuse_absence(i, format!("request {i}")),
                "{kind} is not excused"
            );
        }
        assert_eq!(sim.excused(), Vec::new(), "a false records nothing");
        assert_eq!(sim.coverage().get("excuse:absence"), None);
        return;
    }
    panic!("no crash offset in 0..400 answered the five kinds");
}

#[table(global)]
struct Booted {
    id: Id<Booted>,
    n: u64,
}

/// What `commits_at_open` hands back.
type OpenRun = (Vec<String>, Vec<Option<u64>>, Excused, Sim);

/// One run whose build commits a `Booted` row on every open and, on its first
/// open after the power cycle, an API key ten minutes ahead of the clock, so
/// that boot's kernel is refused for the clock and the tail boots again after
/// waiting it out. `Some` when the phase acked request 0 and the tail
/// excused its absence: the phase's answers, every post-cycle open's
/// `recovered_through` in open order, the excuse, and the run's sim.
fn commits_at_open(seed: u64) -> Option<OpenRun> {
    let sim = Sim::with_faults(
        seed,
        FaultConfig {
            clock_skew: 90_000_000_000,
            ..baa_config(1.0, 0.0)
        },
    );
    let cycled = Cell::new(false);
    let refused = Cell::new(false);
    let boots = Cell::new(0u64);
    let opens = std::cell::RefCell::new(Vec::new());
    let drive = Drive::new(&sim, |sim: &Sim| {
        let mut app = App::open(
            Box::new(sim.disk()),
            Schema::new()
                .table::<Entry>()
                .table::<Slot>()
                .table::<Booted>(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )?
        .mount(routes![write_entry]);
        if cycled.get() {
            opens.borrow_mut().push(app.db().recovered_through());
        }
        boots.set(boots.get() + 1);
        let n = boots.get();
        let refuse = cycled.get() && !refused.get();
        let ahead = WallTime::from_nanos(sim.clock().wall().as_nanos() + 600_000_000_000);
        app.transact_for_tests(|tx| {
            tx.put(&Booted {
                id: Id::from_raw(n),
                n,
            });
            if refuse {
                tx.put(&ApiKey {
                    id: Id::from_raw(n),
                    key_hash: String::new(),
                    subject: "ahead".to_string(),
                    created_at: ahead,
                });
            }
            Ok::<(), io::Error>(())
        })
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
        refused.set(refused.get() || refuse);
        Ok(app)
    });
    let phase = drive
        .faulted_phase(&baa_requests(), Duration::from_secs(1))
        .ok()?;
    if phase.status(0) != Some(200) {
        return None;
    }
    cycled.set(true);
    let recovered = drive.recover(&phase, Duration::from_secs(1)).ok()??;
    if !recovered.excuse_absence(0, "Entry 1 (bravo)") {
        return None;
    }
    let answers = shape(&phase.answers);
    drop((recovered, drive));
    let excused = sim.excused().pop()?;
    Some((answers, opens.into_inner(), excused, sim))
}

/// Review focus 1: a build that commits while it opens. The first boot after
/// the power cycle commits its row and is then refused for the clock, so the
/// second open recovers through that row, which took the first cut number:
/// judged there, the cut ack would read as kept. It is judged at the first
/// open, and stays excused.
#[test]
fn a_build_that_commits_at_open_is_judged_by_the_first_open() {
    const BASE: u64 = 0xF125_0000;
    const SEARCH: u64 = 2_048;
    for seed in BASE..BASE + SEARCH {
        let Some((answers, opens, excused, sim)) = commits_at_open(seed) else {
            continue;
        };
        // Exactly two opens after the power cycle: the refused boot's and
        // the one after the wait.
        let [first, second] = opens[..] else {
            continue;
        };
        // The case: the second open recovered more than the first, enough to
        // cover the cut ack's number.
        if !(second > first && second.is_some_and(|second| excused.seq <= second)) {
            continue;
        }
        println!(
            "{seed:#x}: answers {answers:?}, post-cycle opens recovered through {first:?} then \
             {second:?}, and request 0's record is sequence {}",
            excused.seq
        );
        assert_eq!(answers[0], "200");
        assert!(
            first.is_none_or(|first| excused.seq > first),
            "the ack is above the first open's recovered_through, so the first open cut it"
        );
        assert!(
            sim.coverage().contains_key("clock:skewed"),
            "the tail's first kernel was refused for a clock a clock axis explains, so the tail \
             waited and booted again"
        );
        assert_eq!(excused.ack, 0);
        assert_eq!(excused.label, "POST /write/1/bravo");
        return;
    }
    panic!(
        "no seed in {BASE:#x}..{:#x} cut request 0's commit with a second post-cycle open \
         recovering through its number",
        BASE + SEARCH
    );
}

/// Review focus 2: a replayed answer stands only for the record of a first
/// copy identical to it in method, path, query, headers and body. Two writes
/// under one intent id, path and body, each under its own API key of one
/// account: both keys name subject `acct`, so the second is answered from the
/// first's intent record. The drive cannot see that two credentials name one
/// principal, so the second maps to no record and is never excused, though the
/// first's commit was cut.
#[test]
fn a_replay_maps_only_to_an_identical_first_copy() {
    const BASE: u64 = 0x2E91_0000;
    const SEARCH: u64 = 4_096;
    let with_key = |key: &str| {
        write_req(1, "bravo")
            .intent("one-intent")
            .header("authorization", format!("Bearer {key}"))
    };
    let requests = [
        (Duration::from_millis(0), with_key("key-one")),
        (Duration::from_millis(1), with_key("key-two")),
        (Duration::from_millis(2), write_req(2, "alpha")),
    ];
    for seed in BASE..BASE + SEARCH {
        let sim = Sim::with_faults(seed, baa_config(1.0, 0.0));
        let drive = Drive::new(&sim, |sim: &Sim| {
            let mut app = ledger(sim)?;
            app.transact_for_tests(|tx| {
                for (n, raw) in [(1, "key-one"), (2, "key-two")] {
                    if tx.get(Id::<ApiKey>::from_raw(n))?.is_none() {
                        tx.put(&ApiKey {
                            id: Id::from_raw(n),
                            key_hash: charpente::auth::hash_token(raw),
                            subject: "acct".to_string(),
                            created_at: WallTime::UNIX_EPOCH,
                        });
                    }
                }
                Ok::<(), io::Error>(())
            })
            .map_err(|e| io::Error::other(format!("{e:?}")))?;
            Ok(app)
        });
        let Ok(phase) = drive.faulted_phase(&requests, Duration::from_secs(1)) else {
            continue;
        };
        if phase.status(0) != Some(200) || phase.status(1) != Some(200) {
            continue;
        }
        let Ok(Some(recovered)) = drive.recover(&phase, Duration::from_secs(1)) else {
            continue;
        };
        if !recovered.excuse_absence(0, "Entry 1 (bravo), under key-one") {
            continue;
        }
        println!(
            "{seed:#x}: answers {:?}; the first copy's commit was cut",
            shape(&phase.answers)
        );
        assert_eq!(
            sim.coverage().get("drive:unmapped-replay").copied(),
            Some(1),
            "the case: the second was answered from the first's record, and its first copy \
             differs from it (another credential)"
        );
        assert!(
            !recovered.excuse_absence(1, "Entry 1 (bravo), under key-two"),
            "the second's answer never maps to the first's record"
        );
        assert_eq!(
            sim.excused().iter().map(|e| e.ack).collect::<Vec<_>>(),
            [0],
            "only the first's excuse is recorded"
        );
        return;
    }
    panic!(
        "no seed in {BASE:#x}..{:#x} cut the first copy's commit with both answered 200",
        BASE + SEARCH
    );
}

/// An acked commit cut where no durable corruption fired fails `recover` by
/// name, at the first open after the power cycle: the gate's finding is
/// `recover`'s `Err`, never fault fallout and never a failed boot, though
/// the request's path (its label) holds the classifier's words. No faults
/// are drawn: the first boot arms a crash `k` disk operations on, searched
/// for a phase that acks the first write and loses the second to the crash,
/// and the last byte of the log, the acked write's record, is flipped by
/// hand before `recover`, as a platform that lost a durable commit would
/// leave it.
#[test]
fn a_loss_where_no_corruption_fired_fails_recover_by_name() {
    let requests = [
        (Duration::from_millis(0), write_req(1, "injected")),
        (Duration::from_millis(1), write_req(2, "simulated")),
    ];
    for k in 0..400 {
        let sim = Sim::with_faults(0xD7_E100, FaultConfig::none());
        let boots = Cell::new(0u32);
        let drive = Drive::new(&sim, |sim: &Sim| {
            boots.set(boots.get() + 1);
            if boots.get() == 1 {
                sim.crash_disk_after(k);
            }
            ledger(sim)
        });
        let phase = drive
            .faulted_phase(&requests, Duration::from_secs(1))
            .unwrap();
        if shape(&phase.answers) != ["200", "500f"] {
            continue;
        }
        println!("the crash {k} disk operations on acks the first write and not the second");
        sim.restart();
        let disk = sim.disk();
        let segment = disk.list("wal/").unwrap().into_iter().max().unwrap();
        let file = disk.open(&segment).unwrap();
        let end = file.len().unwrap();
        let mut last = [0u8; 1];
        file.read_at(end - 1, &mut last).unwrap();
        file.write_at(end - 1, &[last[0] ^ 0xFF]).unwrap();
        file.sync().unwrap();
        drop(file);
        let err = match drive.recover(&phase, Duration::from_secs(1)) {
            Err(err) => err,
            Ok(recovered) => panic!(
                "a loss where nothing fired fails the run, but recover returned Ok (booted: \
                 {}, gave up: {:?})",
                recovered.is_some(),
                sim.gave_up()
            ),
        };
        assert!(!corruption_fired(&sim), "the case: no corruption fired");
        assert!(
            err.starts_with(
                "Losses::opened: an acked commit was lost where no durable corruption fired: \
                 ack 0 (\"POST /write/1/injected\") was acknowledged at log sequence "
            ),
            "{err}"
        );
        assert_eq!(
            charpente_sim::checks::classify(&err),
            charpente_sim::checks::FaultReason::Unrelated,
            "a finding, never fallout, whatever the label says"
        );
        assert_eq!(sim.gave_up(), None, "a finding is no give-up");
        assert_eq!(
            sim.coverage().get("boot:retried"),
            None,
            "and no failed boot: the tail booted once and stopped on the gate"
        );
        assert_eq!(sim.excused(), Vec::new());
        return;
    }
    panic!("no crash offset in 0..400 acked the first write and lost the second");
}

/// `recover` answers excuses by the requests `faulted_phase` acked, so the
/// phase it is handed must hold those requests; a hand-built phase is fine
/// on a drive whose phase never ran.
#[test]
#[should_panic(
    expected = "contract: Drive::recover's phase holds other requests than the Phase \
                Drive::faulted_phase returned on this drive: request 0 differs — pass the \
                Phase faulted_phase returned, with its requests as they came back (its \
                answers may be edited)"
)]
fn recover_refuses_a_phase_whose_requests_are_not_the_faulted_phases() {
    // No faults: the contract panics before `recover` power-cycles, so any
    // seed shows it.
    let sim = Sim::with_faults(0xD7_5002, FaultConfig::none());
    let drive = Drive::new(&sim, notes);
    let mut phase = drive
        .faulted_phase(&posts(&[1]), Duration::from_secs(1))
        .unwrap();
    phase.requests[0] = post(2);
    let _ = drive.recover(&phase, Duration::from_secs(1));
}

#[test]
fn succeeded_is_any_2xx_and_nothing_else() {
    let slots = [
        Some(200),
        Some(201),
        Some(202),
        Some(299),
        Some(300),
        Some(409),
        None,
    ];
    let phase = Phase {
        requests: Vec::new(),
        answers: slots.map(|s| s.map(|status| (status, Vec::new()))).to_vec(),
    };
    let got: Vec<bool> = (0..slots.len()).map(|i| phase.succeeded(i)).collect();
    assert_eq!(got, [true, true, true, true, false, false, false]);

    // 0xD7_0000 at rate 0.3 is the first-boot-lost seed above: the tail
    // re-sends every request, answering 400, 500, then 200s, asserted first
    // as the seed's reason. The table above pins the predicate the two
    // methods share; this half pins that `Recovered::succeeded` reads it.
    let sim = Sim::with_faults(0xD7_0000, disk_faults(0.3));
    let drive = Drive::new(&sim, notes);
    let phase = drive
        .faulted_phase(&posts(&NOTES), Duration::from_secs(1))
        .unwrap();
    let recovered = drive
        .recover(&phase, Duration::from_secs(1))
        .unwrap()
        .expect("the fault-free tail boots");
    let statuses: Vec<Option<u16>> = (0..NOTES.len()).map(|i| recovered.status(i)).collect();
    assert_eq!(
        statuses,
        [
            Some(400),
            Some(500),
            Some(200),
            Some(200),
            Some(200),
            Some(200),
            Some(200),
            Some(200)
        ],
        "the tail re-sent every request"
    );
    let got: Vec<bool> = (0..NOTES.len()).map(|i| recovered.succeeded(i)).collect();
    assert_eq!(got, [false, false, true, true, true, true, true, true]);
}

// --------------------------------------------- an outage a day into the run
//
// The app whose bug no run met while an outage opened in the first 2 s of
// virtual time and lasted at most 4 h (the placed-outage spec,
// docs/superpowers/specs/2027-01-01-placed-outage-design.md): a renewal due a
// day after its plan, so nothing is called until the second day. It runs
// through the app harness, which draws the outage as `charpente test --sim`
// does.
mod day_out {
    use std::collections::BTreeMap;

    use charpente::Dead;
    use charpente_sim::harness::{self, HarnessArgs, SimTest};
    use charpente_sim::outbound::{Idempotent, Recorder};

    use super::*;

    const DAY: Duration = Duration::from_secs(86_400);

    #[table(global)]
    struct Plan {
        id: Id<Plan>,
    }

    /// A renewal on the default policy, whose call carries the platform's
    /// key, with `$again` as what its `on_dead` does.
    macro_rules! renewal {
        ($name:ident, |$tx:ident, $job:ident, $dead:ident| $again:expr) => {
            #[job(global, on_dead, outbound = "pay.test")]
            struct $name {
                plan: u64,
            }

            impl $name {
                fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
                    Ok(Some(
                        Call::post("/renew")
                            .header("idempotency-key", key.as_str())
                            .form(&[("plan", self.plan.to_string())]),
                    ))
                }

                fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
                    settled("pay.test", &reply)
                }

                fn on_dead(self, $tx: &mut Tx, $dead: Dead<Self>) -> Result<(), JobError> {
                    let $job = self;
                    $again;
                    Ok(())
                }
            }
        };
    }

    // Right: the dead job's effect goes out again under the dead job's key.
    renewal!(Kept, |tx, _job, dead| tx.reissue_after(HOUR, dead));
    // The planted bug: a new job carries a new key, so a charge that landed
    // before its job died is applied twice.
    renewal!(Fresh, |tx, job, _dead| tx
        .enqueue_after(HOUR, Fresh { plan: job.plan }));

    #[route(POST "/kept/:id", public)]
    fn kept(tx: &mut Tx, id: Id<Plan>) -> Result<Id<Plan>, ApiError> {
        tx.put(&Plan { id });
        tx.enqueue_after(DAY, Kept { plan: id.raw() });
        Ok(id)
    }

    #[route(POST "/fresh/:id", public)]
    fn fresh(tx: &mut Tx, id: Id<Plan>) -> Result<Id<Plan>, ApiError> {
        tx.put(&Plan { id });
        tx.enqueue_after(DAY, Fresh { plan: id.raw() });
        Ok(id)
    }

    fn app(sim: &Sim) -> io::Result<App> {
        Ok(App::open(
            Box::new(sim.disk()),
            Schema::new().table::<Plan>(),
            Box::new(sim.entropy()),
            AppConfig::default(),
        )?
        .mount(routes![kept, fresh])
        .mount_jobs(jobs![Kept, Fresh])
        .outbound(Host::new("pay.test")))
    }

    /// Posts `plans` plans to `path`, runs two days on, and holds that
    /// pay.test applied no plan's renewal twice. Marks `day-out:died` once in
    /// a run that took a renewal to Dead.
    fn charged_once(sim: &mut Sim, path: &str, plans: u64) -> Result<(), String> {
        sim.remote(
            "pay.test",
            Idempotent::header("idempotency-key", Recorder::new()),
        );
        let requests: Vec<(Duration, Request)> = (1..=plans)
            .map(|i| {
                (
                    Duration::from_millis(i),
                    Request::new(Method::Post, format!("/{path}/{i}")),
                )
            })
            .collect();
        let drive = Drive::new(sim, app);
        let phase = drive.faulted_phase(&requests, Duration::from_secs(2))?;
        let Some(recovered) = drive.recover(&phase, 2 * DAY)? else {
            return Ok(());
        };
        let snap = recovered.kernel.app().db().snapshot();
        let rows = snap
            .and_then(|s| s.scan::<JobRow>())
            .map_err(|e| e.to_string())?;
        if rows.iter().any(|row| row.status == JobStatus::Dead) {
            sim.cover("day-out:died");
        }
        let mut applied: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
        sim.with_remote("pay.test", |m: &Idempotent<Recorder>| {
            for call in m.inner().calls() {
                *applied.entry(call.body.clone()).or_insert(0) += 1;
            }
        });
        match applied.iter().find(|(_, n)| **n > 1) {
            Some((plan, n)) => Err(format!(
                "double charge: pay.test applied the renewal of {} {n} times",
                String::from_utf8_lossy(plan)
            )),
            None => Ok(()),
        }
    }

    fn reissued_renewals_charge_once(sim: &mut Sim) -> Result<(), String> {
        let plans = sim.input().between("plans", 1, 4);
        charged_once(sim, "kept", plans)
    }

    fn fresh_renewals_charge_once(sim: &mut Sim) -> Result<(), String> {
        let plans = sim.input().between("plans", 1, 4);
        charged_once(sim, "fresh", plans)
    }

    fn one_reissued_renewal_charges_once(sim: &mut Sim) -> Result<(), String> {
        charged_once(sim, "kept", 1)
    }

    fn check(name: &'static str, run: fn(&mut Sim) -> Result<(), String>) -> SimTest {
        SimTest {
            name,
            run,
            require: &[],
        }
    }

    fn batch(checks: &[SimTest], args: &str) -> String {
        let args = HarnessArgs::parse(args.split(' ').map(str::to_string)).unwrap();
        let mut out = Vec::new();
        harness::run(checks, &args, &mut out);
        String::from_utf8(out).unwrap()
    }

    /// The number `text` holds right after `before`; 0 when it is not there.
    fn number_after(text: &str, before: &str) -> u64 {
        let rest = text.split_once(before).map_or("", |(_, rest)| rest);
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
        digits.and_then(|d| d.parse().ok()).unwrap_or(0)
    }

    /// A job that died may have been applied, so its effect goes out again
    /// only under its own key. `Kept` does that and no run faults it; `Fresh`
    /// enqueues a new job, and runs in which the charge landed, its reply was
    /// lost and the host then stayed away past the last attempt catch it.
    /// Under this seed 56 of 1020 tested runs do. The floor is five standard
    /// deviations below that, so only a draw that reaches the case less often
    /// goes red, not one whose universes were renamed.
    #[test]
    fn a_second_key_after_dead_is_caught_a_day_out() {
        let out = batch(
            &[
                check(
                    "reissued_renewals_charge_once",
                    reissued_renewals_charge_once,
                ),
                check("fresh_renewals_charge_once", fresh_renewals_charge_once),
            ],
            "--runs 1024 --master-seed 0x1",
        );
        assert!(
            out.contains("check reissued_renewals_charge_once ... ok  ("),
            "a re-issue under the dead job's key is right:\n{out}"
        );
        let failed = number_after(&out, "distinct inputs: ");
        assert!(
            failed >= 20,
            "{failed} runs caught the second key, and the floor is 20:\n{out}"
        );
        assert!(
            out.contains("sim failure in fresh_renewals_charge_once: double charge: pay.test"),
            "{out}"
        );
        // The site, in the shrunk run: one plan's renewal, whose first call
        // opened the outage.
        assert!(
            out.contains(
                "\n  outage: pay.test's call 1, 86400.001 s into the run, reached it and its \
                 reply was lost; it then refused 4 calls in 1800 s. That call may have been \
                 applied: "
            ),
            "{out}"
        );
    }

    /// An outage can open after the quiesce, on a call the tail makes, a day
    /// into the run, and the tail runs on until the renewal it refuses has
    /// settled. Fault-free but for that outage, so the seed only names the
    /// universe. The renewal's first call is answered 503. Its second, 30 s on,
    /// lands and opens a 4 h outage.
    #[test]
    fn an_outage_that_opens_in_the_tail_is_run_to_its_end() {
        let sim = Sim::with_faults(
            0xD7_0C01,
            FaultConfig {
                outbound_outage: Some(Outage {
                    call: 2.try_into().unwrap(),
                    lands: true,
                    length: 4 * HOUR,
                }),
                ..FaultConfig::none()
            },
        );
        let mut calls = 0;
        sim.remote(
            "pay.test",
            charpente_sim::outbound::from_fn(move |_: &OutboundCall| {
                calls += 1;
                OutboundReply {
                    status: if calls == 1 { 503 } else { 200 },
                    headers: Vec::new(),
                    body: Vec::new(),
                }
            }),
        );
        let drive = Drive::new(&sim, app);
        let phase = drive
            .faulted_phase(
                &[(Duration::ZERO, Request::new(Method::Post, "/kept/1"))],
                Duration::from_secs(1),
            )
            .unwrap();
        let recovered = drive
            .recover(&phase, DAY + Duration::from_secs(10))
            .unwrap()
            .expect("the fault-free tail boots");
        let snap = recovered.kernel.app().db().snapshot().unwrap();
        // Call times from the first, in seconds. The job's other three, to 480,
        // are refused, and it dies. Each re-issue, due 3600 after a death,
        // makes five calls in 450: those due at 4 080, 8 130 and 12 180 die
        // inside the outage, which ends at 14 430, and the one due at 16 230
        // is answered.
        let dead = ("Kept".to_string(), JobStatus::Dead, 5);
        let done = ("Kept".to_string(), JobStatus::Done, 0);
        assert_eq!(
            outbound_rows(&snap),
            [dead.clone(), dead.clone(), dead.clone(), dead, done]
        );
        let delivered = sim.outbound_deliveries();
        let at: Vec<u64> = delivered
            .iter()
            .map(|d| (Duration::from_nanos(d.at) - DAY).as_secs())
            .collect();
        assert_eq!(at, [0, 30, 16_230], "the calls that reached pay.test");
        assert!(delivered.iter().all(|d| d.key == delivered[0].key));
        // The tail's own run ends 10 s after the first call. The first
        // extension was sized for the second call's own deadline, before that
        // call opened the outage. The second reaches the outage's end, and the
        // third the last re-issue.
        assert_eq!(recovered.extensions, 3);
    }

    /// An app that makes one call in a run can `require` its job's Dead path.
    /// Its one renewal goes Dead in about 8% of runs, which a 256-run batch
    /// misses 5 times in 10 billion. outbound-fixture cannot hold this, since
    /// it makes six calls a run. The floor, 5.1%, is five standard deviations
    /// below the draw's 8% over these runs, and three above the 3.7% of a
    /// draw that does not favour a host's first call.
    #[test]
    fn one_call_reaches_dead_often_enough_to_require() {
        let out = batch(
            &[check(
                "one_reissued_renewal_charges_once",
                one_reissued_renewal_charges_once,
            )],
            "--runs 2048 --master-seed 0x1 --format json",
        );
        let died = number_after(&out, "\"day-out:died\":");
        assert!(
            died >= 104,
            "the renewal went Dead in {died} of 2048 runs, and the floor is 104:\n{out}"
        );
    }
}

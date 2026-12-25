//! Where a restore's time went, and which runs may be published. `restore_bench` takes the
//! times. Like its siblings, this half carries no deny-list suppression, so it can't read a clock.
//!
//! `restore` GETs one object at a time and works on it before it GETs the next, so the time
//! between two GETs is the work on the object the first one brought. That splits a restore into
//! phases from outside, with nothing added to the code being measured.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::compile_accounting::{Invalid, contended, spread};

/// One GET. Times count from the start of the restore.
#[derive(Debug, Clone)]
pub struct Get {
    pub key: String,
    pub bytes: u64,
    pub start: Duration,
    pub end: Duration,
}

/// One restore, from an empty directory to the first answered request. The parts add up to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Run {
    /// Inside the object store, all GETs together. `restore_bench` serves them from memory.
    pub download: Duration,
    /// Reading what the backup holds and checking its log, before anything is written.
    pub check: Duration,
    /// Storing the snapshot's rows with their index entries, and opening the database on them.
    pub rows: Duration,
    /// Replaying the log since the snapshot, with its index entries, up to the last checkpoint.
    /// Without a log that checkpoint is in `rows`.
    pub replay: Duration,
    /// Starting the app on the restored directory, up to its first answer.
    pub start: Duration,
}

impl Run {
    pub fn total(&self) -> Duration {
        self.download + self.check + self.rows + self.replay + self.start
    }
}

/// Splits a restore that ended at `restored`, and whose app gave its first answer at `answered`.
pub fn split(gets: &[Get], restored: Duration, answered: Duration) -> Run {
    // The last GET of each key. `restore` reads some objects twice: first to check them, and
    // again to use them.
    let last: BTreeMap<&str, usize> = gets
        .iter()
        .enumerate()
        .map(|(i, get)| (get.key.as_str(), i))
        .collect();
    let mut run = Run {
        check: gets.first().map_or(restored, |get| get.start),
        start: answered - restored,
        ..Run::default()
    };
    for (i, get) in gets.iter().enumerate() {
        run.download += get.end - get.start;
        let work = gets.get(i + 1).map_or(restored, |next| next.start) - get.end;
        let describes = !get.key.contains("/segments/")
            && (!get.key.contains("/snapshot/") || get.key.contains("/snapshot/meta"));
        if describes || last[get.key.as_str()] != i {
            run.check += work;
        } else if get.key.contains("/segments/") {
            run.replay += work;
        } else {
            run.rows += work;
        }
    }
    run
}

/// Why a run doesn't count, if it doesn't: the machine slept, or was busy with something else.
pub fn refusal(suspension: Option<String>, load: Option<f64>, cores: usize) -> Option<Invalid> {
    suspension
        .map(Invalid::Suspended)
        .or_else(|| contended(load, cores))
}

/// How many times as long as before the first case a small write may take to be durable.
pub const MAX_SYNC_GROWTH: u32 = 2;

/// Why a run doesn't count if a small write took `first` before the first case, and takes `before`
/// now that the run is about to begin.
pub fn disk_busy(first: Duration, before: Duration) -> Option<Invalid> {
    (before > first * MAX_SYNC_GROWTH).then_some(Invalid::DiskBusy { first, before })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub n: usize,
    /// The run with the median total, whole, so that its parts still add up.
    pub median: Run,
    pub fastest: Duration,
    pub slowest: Duration,
    pub spread_percent: u64,
}

pub fn summarize(runs: &[Run]) -> Result<Summary, Invalid> {
    let mut runs = runs.to_vec();
    runs.sort_by_key(Run::total);
    let totals: Vec<Duration> = runs.iter().map(Run::total).collect();
    let spread_percent = spread(&totals)?;
    Ok(Summary {
        n: runs.len(),
        median: runs[runs.len() / 2],
        fastest: totals[0],
        slowest: totals[totals.len() - 1],
        spread_percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Every GET takes 1 ms, and `work` is what follows it.
    fn gets(keys: &[(&str, u64)]) -> (Vec<Get>, Duration) {
        let mut now = ms(5);
        let mut gets = Vec::new();
        for (key, work) in keys {
            gets.push(Get {
                key: format!("bench/{key}"),
                bytes: 1,
                start: now,
                end: now + ms(1),
            });
            now += ms(1 + work);
        }
        (gets, now)
    }

    #[test]
    fn a_restore_is_split_by_what_each_get_was_for() {
        let (gets, restored) = gets(&[
            ("manifest", 10),
            ("0/snapshot/meta-aa", 10),
            ("0/snapshot/charpente.schema/0-aa", 10),
            ("0/segments/1-aa.log", 10),
            ("0/segments/2-aa.log", 10),
            ("0/snapshot/charpente.schema/0-aa", 100),
            ("0/snapshot/Plain/0-aa", 100),
            ("0/snapshot/Plain/1-aa", 100),
            ("0/segments/1-aa.log", 1_000),
            ("0/segments/2-aa.log", 1_000),
        ]);
        let run = split(&gets, restored, restored + ms(7));
        let expected = Run {
            download: ms(10),
            check: ms(55),
            rows: ms(300),
            replay: ms(2_000),
            start: ms(7),
        };
        assert_eq!(run, expected);
        assert_eq!(run.total(), restored + ms(7), "the parts add up");
    }

    #[test]
    fn without_a_log_nothing_counts_as_replay() {
        let (gets, restored) = gets(&[
            ("manifest", 1),
            ("0/snapshot/meta-aa", 1),
            ("0/snapshot/Plain/0-aa", 50),
        ]);
        let run = split(&gets, restored, restored);
        assert_eq!((run.rows, run.replay), (ms(50), ms(0)));
    }

    #[test]
    fn the_summary_is_one_whole_run() {
        let run = |rows, replay| Run {
            rows: ms(rows),
            replay: ms(replay),
            ..Run::default()
        };
        // The median of each part alone would be 500 and 500, a run that never was.
        let summary = summarize(&[run(400, 650), run(600, 400), run(500, 520)]).unwrap();
        assert_eq!(summary.median, run(500, 520));
        assert_eq!((summary.fastest, summary.slowest), (ms(1_000), ms(1_050)));
        assert_eq!((summary.n, summary.spread_percent), (3, 5));
    }

    #[test]
    fn the_harness_rules_apply() {
        let run = |rows| Run {
            rows: ms(rows),
            ..Run::default()
        };
        let two = summarize(&[run(100), run(100)]);
        assert_eq!(two, Err(Invalid::TooFewObservations { got: 2 }));
        let apart = summarize(&[run(100), run(100), run(200)]);
        let spread_percent = 100;
        assert_eq!(apart, Err(Invalid::Unstable { spread_percent }));
        assert!(matches!(
            refusal(None, Some(9.0), 12),
            Some(Invalid::Contended { .. })
        ));
        assert!(matches!(
            refusal(Some("slept".to_string()), Some(0.1), 12),
            Some(Invalid::Suspended(_))
        ));
        assert_eq!(refusal(None, Some(0.1), 12), None);
        assert_eq!(disk_busy(ms(4), ms(8)), None);
        let (first, before) = (ms(4), ms(9));
        assert_eq!(
            disk_busy(first, before),
            Some(Invalid::DiskBusy { first, before })
        );
    }
}

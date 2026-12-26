//! What a backup costs the app that makes it, from the replies a client timed, and what may be
//! said about it. `archive_bench` takes the times. Like its siblings, this half carries no
//! deny-list suppression, so it can't read a clock.
//!
//! The limits below were written before the first number (docs/BENCH.md, "What a backup costs a
//! running app").

use std::time::Duration;

use crate::measure::percentile;

/// One request, by when it was due after the window opened, and how long its client then waited.
#[derive(Debug, Clone, Copy)]
pub struct Reply {
    pub due: Duration,
    pub took: Duration,
}

/// What one run's window showed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub per_second: f64,
    pub p50: Duration,
    pub p99: Duration,
    pub p999: Duration,
    pub slowest: Duration,
}

pub fn reading(replies: &[Reply], window: Duration) -> Reading {
    let mut took: Vec<u64> = replies.iter().map(|r| r.took.as_micros() as u64).collect();
    took.sort_unstable();
    let at = |p| Duration::from_micros(percentile(&took, p));
    Reading {
        per_second: replies.len() as f64 / window.as_secs_f64(),
        p50: at(50.0),
        p99: at(99.0),
        p999: at(99.9),
        slowest: at(100.0),
    }
}

/// How many separate moments a second had replies slower than `over`. A stall of the whole app
/// is one moment, however many requests it holds up.
pub fn slow_moments(replies: &[Reply], over: Duration, window: Duration) -> f64 {
    const APART: Duration = Duration::from_millis(100);
    let slow = replies.iter().filter(|r| r.took > over);
    let mut ends: Vec<Duration> = slow.map(|r| r.due + r.took).collect();
    ends.sort_unstable();
    let gaps = ends.windows(2).filter(|w| w[1] - w[0] > APART).count();
    (gaps + usize::from(!ends.is_empty())) as f64 / window.as_secs_f64()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    PerSecond,
    P50,
    P99,
    P999,
    Slowest,
}

/// What a change means, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cost {
    /// No measurable cost.
    None,
    Small,
    /// GUIDE §15 has to state it.
    Noticeable,
    /// The pairs contradict each other by too much to say.
    Unresolved,
    /// A reason to change the design.
    Design,
}

impl Measure {
    pub const ALL: [Measure; 5] = [
        Measure::PerSecond,
        Measure::P50,
        Measure::P99,
        Measure::P999,
        Measure::Slowest,
    ];

    /// Below the first, a change is no measurable cost. Up to the second it is small, and above
    /// the third it is a reason to change the design. In percent, and for the last two in syncs.
    fn limits(self) -> [f64; 3] {
        match self {
            Measure::PerSecond | Measure::P50 => [2.0, 5.0, 10.0],
            Measure::P99 => [5.0, 10.0, 25.0],
            Measure::P999 | Measure::Slowest => [0.5, 2.0, 5.0],
        }
    }

    /// How much worse `with` is than `without`. `sync` is what this disk takes for a small write.
    fn worse(self, without: &Reading, with: &Reading, sync: Duration) -> f64 {
        let percent = |a: f64, b: f64| (b / a - 1.0) * 100.0;
        let longer = |of: fn(&Reading) -> Duration| {
            let [a, b] = [without, with].map(|r| of(r).as_secs_f64());
            match self {
                Measure::P999 | Measure::Slowest => (b - a) / sync.as_secs_f64(),
                _ => percent(a, b),
            }
        };
        match self {
            Measure::PerSecond => -percent(without.per_second, with.per_second),
            Measure::P50 => longer(|r| r.p50),
            Measure::P99 => longer(|r| r.p99),
            Measure::P999 => longer(|r| r.p999),
            Measure::Slowest => longer(|r| r.slowest),
        }
    }
}

/// How many rounds the long run has, and in how many of them a value has to be worse. Chance alone
/// does that in 2 of 100 such runs.
pub const LONG: (usize, usize) = (20, 15);

/// How much worse the runs with a backup were than the ones without it, pair by pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// In how many pairs it was worse at all.
    pub pairs: usize,
    pub median: f64,
    pub least: f64,
    pub most: f64,
    pub cost: Cost,
}

pub fn change(measure: Measure, pairs: &[(Reading, Reading)], sync: Duration) -> Change {
    let mut worse: Vec<f64> = pairs
        .iter()
        .map(|(without, with)| measure.worse(without, with, sync))
        .collect();
    worse.sort_by(f64::total_cmp);
    let (median, least, most) = (worse[worse.len() / 2], worse[0], worse[worse.len() - 1]);
    let [none, small, design] = measure.limits();
    let pairs = worse.iter().filter(|w| **w > 0.0).count();
    // One pair of a few that says otherwise is enough for a doubt.
    let agree = match worse.len() >= LONG.0 {
        true => pairs >= LONG.1,
        false => pairs == worse.len(),
    };
    let cost = if median < none || (!agree && median <= small) {
        Cost::None
    } else if !agree {
        Cost::Unresolved
    } else if median <= small {
        Cost::Small
    } else if median <= design {
        Cost::Noticeable
    } else {
        Cost::Design
    };
    Change {
        pairs,
        median,
        least,
        most,
        cost,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const SYNC: Duration = ms(4);

    fn flat(per_second: f64, took: Duration) -> Reading {
        Reading {
            per_second,
            p50: took,
            p99: took,
            p999: took,
            slowest: took,
        }
    }

    #[test]
    fn a_reading_is_taken_from_every_reply() {
        let replies: Vec<Reply> = (1..=1_050)
            .map(|n| Reply {
                due: ms(n),
                took: ms(n),
            })
            .collect();
        let expected = Reading {
            per_second: 500.0,
            p50: ms(525),
            p99: ms(1_040),
            p999: ms(1_049),
            slowest: ms(1_050),
        };
        assert_eq!(reading(&replies, ms(2_100)), expected);
    }

    #[test]
    fn requests_held_up_together_are_one_moment() {
        // Three wait for the same 30 ms, one waits a second later, and one isn't slow.
        let replies =
            [(0, 40), (10, 30), (20, 20), (1_000, 30), (1_500, 5)].map(|(due, took)| Reply {
                due: ms(due),
                took: ms(took),
            });
        assert_eq!(slow_moments(&replies, ms(10), ms(2_000)), 1.0);
        assert_eq!(slow_moments(&replies, ms(50), ms(2_000)), 0.0);
    }

    #[test]
    fn a_loss_is_worse_in_either_direction_of_the_measure() {
        let (without, with) = (flat(1_000.0, ms(10)), flat(900.0, ms(12)));
        let worse = |m: Measure| m.worse(&without, &with, SYNC).round();
        assert_eq!(worse(Measure::PerSecond), 10.0);
        assert_eq!(worse(Measure::P50), 20.0);
        assert_eq!(worse(Measure::P99), 20.0);
        let half_a_sync = Measure::P999.worse(&without, &with, SYNC);
        assert!((half_a_sync - 0.5).abs() < 1e-9, "got {half_a_sync}");
    }

    fn cost(worse: [f64; 5]) -> Cost {
        let pairs = worse.map(|w| (flat(1_000.0, ms(1)), flat(1_000.0 - 10.0 * w, ms(1))));
        change(Measure::PerSecond, &pairs, SYNC).cost
    }

    #[test]
    fn the_limits_and_the_pairs_decide_together() {
        assert_eq!(cost([1.0, 1.0, 1.0, 1.0, 9.0]), Cost::None);
        assert_eq!(cost([-9.0, -9.0, -9.0, -9.0, -9.0]), Cost::None);
        assert_eq!(cost([1.0, 3.0, 3.0, 3.0, 9.0]), Cost::Small);
        assert_eq!(cost([-1.0, 3.0, 3.0, 3.0, 9.0]), Cost::None);
        assert_eq!(cost([1.0, 6.0, 7.0, 8.0, 9.0]), Cost::Noticeable);
        assert_eq!(cost([-1.0, 6.0, 7.0, 8.0, 9.0]), Cost::Unresolved);
        assert_eq!(cost([1.0, 6.0, 11.0, 12.0, 13.0]), Cost::Design);
        assert_eq!(cost([-1.0, 6.0, 11.0, 12.0, 13.0]), Cost::Unresolved);
    }

    #[test]
    fn the_long_run_needs_fifteen_of_twenty_rounds() {
        let long = |worse: usize| {
            let pairs: Vec<_> = (0..20)
                .map(|n| if n < worse { 910.0 } else { 1_010.0 })
                .map(|with| (flat(1_000.0, ms(1)), flat(with, ms(1))))
                .collect();
            let change = change(Measure::PerSecond, &pairs, SYNC);
            assert_eq!(change.pairs, worse);
            change.cost
        };
        assert_eq!(long(20), Cost::Noticeable);
        assert_eq!(long(15), Cost::Noticeable);
        assert_eq!(long(14), Cost::Unresolved);
        assert_eq!(long(9), Cost::None);
    }
}

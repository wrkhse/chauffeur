//! Paired comparison of Harbor variants: pass rates with Wilson intervals,
//! McNemar's exact test on the pairs only one variant solved, and bootstrap
//! intervals on the paired differences in cost and agent time. Trials pair by
//! task and round, so each task's difficulty cancels out.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::harbor::{Trial, Usage};
use crate::stats::{mean_f64, to_f64};

/// The z value of a two-sided 95% interval.
const Z95: f64 = 1.96;
/// Bootstrap resamples per interval.
const RESAMPLES: usize = 10_000;
/// The bootstrap's fixed seed, so a report rebuilds the same.
const SEED: u64 = 0x00C0_FFEE;

/// Prices in US dollars per million tokens, for trials whose agent reported
/// tokens but no cost. A price not given is unknown, not free.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Prices {
    pub input: Option<f64>,
    pub cache: Option<f64>,
    pub output: Option<f64>,
}

impl Prices {
    /// Whether all token prices were explicitly declared free.
    #[must_use]
    pub fn is_free(&self) -> bool {
        self.input == Some(0.0) && self.output == Some(0.0) && self.cache == Some(0.0)
    }

    /// The trial's cost: the agent's own figure, else its tokens at these
    /// prices; none when the agent reported neither, or a price its tokens
    /// need is missing (cache reads need a cache price only when there are
    /// some). A negative or non-finite cost is unknown too: counted, it
    /// would lower the spend the cap holds.
    #[must_use]
    pub fn cost(&self, usage: &Usage) -> Option<f64> {
        let cost = match usage.cost_usd {
            Some(cost) => cost,
            None => {
                let input = to_f64(usage.input_tokens?);
                let output = to_f64(usage.output_tokens?);
                let cache = to_f64(usage.cache_tokens.unwrap_or(0));
                let cache_price = if cache > 0.0 { self.cache? } else { 0.0 };

                ((input - cache).max(0.0) * self.input?
                    + cache * cache_price
                    + output * self.output?)
                    / 1e6
            }
        };

        (cost.is_finite() && cost >= 0.0).then_some(cost)
    }
}

/// One trial of one variant, in round `round`.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub variant: String,
    pub round: usize,
    pub trial: Trial,
}

impl Sample {
    /// Passed (true), failed (false), or not scored: broken (no reward to
    /// count) or judged blind (the judge failed).
    fn passed(&self) -> Option<bool> {
        if self.trial.judge_failed() {
            return None;
        }
        self.trial.reward.map(|reward| reward >= 1.0)
    }
}

/// A two-sided interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub low: f64,
    pub high: f64,
}

impl Interval {
    /// Whether zero lies outside it.
    #[must_use]
    pub fn excludes_zero(&self) -> bool {
        self.low > 0.0 || self.high < 0.0
    }
}

/// The Wilson score interval of `passed` successes in `total` trials.
#[must_use]
pub fn wilson(passed: usize, total: usize) -> Option<Interval> {
    if total == 0 {
        return None;
    }
    let n = to_f64(total as u64);
    let p = to_f64(passed as u64) / n;
    let z2 = Z95 * Z95;
    let centre = (p + z2 / (2.0 * n)) / (1.0 + z2 / n);
    let spread = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / (1.0 + z2 / n);

    Some(Interval {
        low: (centre - spread).max(0.0),
        high: (centre + spread).min(1.0),
    })
}

/// McNemar's exact two-sided p value for `only_a` pairs only the first
/// variant solved and `only_b` only the second did.
#[must_use]
pub fn mcnemar(only_a: usize, only_b: usize) -> f64 {
    let n = only_a + only_b;
    if n == 0 {
        return 1.0;
    }
    // ln C(n, i) - n ln 2, summed over the tail at or below the smaller count.
    let ln2 = std::f64::consts::LN_2;
    let mut ln_choose = 0.0;
    let mut tail = 0.0;

    for i in 0..=only_a.min(only_b) {
        if i > 0 {
            ln_choose += (to_f64((n - i + 1) as u64) / to_f64(i as u64)).ln();
        }
        tail += (ln_choose - to_f64(n as u64) * ln2).exp();
    }

    (2.0 * tail).min(1.0)
}

/// A percentile bootstrap 95% interval of the mean of `values`.
#[must_use]
pub fn bootstrap_mean(values: &[f64]) -> Option<Interval> {
    if values.len() < 2 {
        return None;
    }
    let mut state = SEED;
    let mut next = || {
        // SplitMix64.
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let len = values.len() as u64;
    let mut means: Vec<f64> = (0..RESAMPLES)
        .map(|_| {
            let total: f64 = (0..values.len())
                .map(|_| values[usize::try_from(next() % len).unwrap_or(0)])
                .sum();
            total / to_f64(len)
        })
        .collect();
    means.sort_by(f64::total_cmp);

    Some(Interval {
        low: means[RESAMPLES / 40],
        high: means[RESAMPLES - RESAMPLES / 40 - 1],
    })
}

/// One variant's totals.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub variant: String,
    pub trials: usize,
    pub passed: usize,
    /// Trials with no reward: the agent or environment broke before the check.
    pub broken: usize,
    /// Trials whose judge failed: Chauffeur ran blind, so they are not scored.
    pub judge_failed: usize,
    pub pass_rate: Option<Interval>,
    /// Over the trials whose cost is known; `unknown_cost` counts the rest.
    pub mean_cost: Option<f64>,
    pub unknown_cost: usize,
    pub mean_seconds: Option<f64>,
    pub mean_input_tokens: Option<f64>,
    pub mean_output_tokens: Option<f64>,
}

/// Each variant's totals, in `variants` order.
#[must_use]
pub fn summarize(samples: &[Sample], variants: &[String], prices: Prices) -> Vec<Summary> {
    variants
        .iter()
        .map(|variant| {
            let mine: Vec<&Sample> = samples.iter().filter(|s| &s.variant == variant).collect();
            let scored: Vec<bool> = mine.iter().filter_map(|s| s.passed()).collect();
            let passed = scored.iter().filter(|passed| **passed).count();
            let known = |values: Vec<Option<f64>>| -> Option<f64> {
                let values: Vec<f64> = values.into_iter().flatten().collect();
                (!values.is_empty()).then(|| mean_f64(&values))
            };

            Summary {
                variant: variant.clone(),
                trials: mine.len(),
                passed,
                broken: mine
                    .iter()
                    .filter(|s| s.trial.reward.is_none() && !s.trial.judge_failed())
                    .count(),
                judge_failed: mine.iter().filter(|s| s.trial.judge_failed()).count(),
                pass_rate: wilson(passed, scored.len()),
                mean_cost: known(mine.iter().map(|s| prices.cost(&s.trial.usage)).collect()),
                unknown_cost: mine
                    .iter()
                    .filter(|s| prices.cost(&s.trial.usage).is_none())
                    .count(),
                mean_seconds: known(mine.iter().map(|s| s.trial.agent_seconds).collect()),
                mean_input_tokens: known(
                    mine.iter()
                        .map(|s| s.trial.usage.input_tokens.map(to_f64))
                        .collect(),
                ),
                mean_output_tokens: known(
                    mine.iter()
                        .map(|s| s.trial.usage.output_tokens.map(to_f64))
                        .collect(),
                ),
            }
        })
        .collect()
}

/// A paired difference: its mean, interval and pair count.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    pub pairs: usize,
    pub mean: f64,
    pub interval: Option<Interval>,
}

impl Difference {
    fn of(values: &[f64]) -> Option<Self> {
        (!values.is_empty()).then(|| Self {
            pairs: values.len(),
            mean: mean_f64(values),
            interval: bootstrap_mean(values),
        })
    }
}

/// `b` against `a` over the task-and-round pairs both scored.
#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub a: String,
    pub b: String,
    pub pairs: usize,
    pub both: usize,
    pub only_a: usize,
    pub only_b: usize,
    pub neither: usize,
    /// McNemar's exact p value for the pass rates.
    pub p: f64,
    /// B's cost minus A's, per pair, in dollars.
    pub cost: Option<Difference>,
    /// B's agent seconds minus A's, per pair.
    pub seconds: Option<Difference>,
}

impl Comparison {
    /// B's pass rate minus A's over the pairs.
    #[must_use]
    pub fn pass_difference(&self) -> f64 {
        if self.pairs == 0 {
            return 0.0;
        }
        (to_f64(self.only_b as u64) - to_f64(self.only_a as u64)) / to_f64(self.pairs as u64)
    }
}

/// Pair `b`'s trials with `a`'s by task and round.
#[must_use]
pub fn compare(samples: &[Sample], a: &str, b: &str, prices: Prices) -> Comparison {
    // Harbor runs each task once per round, and the report refuses a
    // second; given one anyway, the first is kept.
    let index = |variant: &str| -> BTreeMap<(String, usize), &Sample> {
        let mut index = BTreeMap::new();
        for s in samples.iter().filter(|s| s.variant == variant) {
            index.entry((s.trial.task.clone(), s.round)).or_insert(s);
        }
        index
    };
    let (left, right) = (index(a), index(b));
    let mut comparison = Comparison {
        a: a.into(),
        b: b.into(),
        pairs: 0,
        both: 0,
        only_a: 0,
        only_b: 0,
        neither: 0,
        p: 1.0,
        cost: None,
        seconds: None,
    };
    let (mut cost, mut seconds) = (Vec::new(), Vec::new());

    for (key, first) in &left {
        let Some(second) = right.get(key) else {
            continue;
        };
        let (Some(x), Some(y)) = (first.passed(), second.passed()) else {
            continue;
        };
        comparison.pairs += 1;
        match (x, y) {
            (true, true) => comparison.both += 1,
            (true, false) => comparison.only_a += 1,
            (false, true) => comparison.only_b += 1,
            (false, false) => comparison.neither += 1,
        }
        if let (Some(x), Some(y)) = (
            prices.cost(&first.trial.usage),
            prices.cost(&second.trial.usage),
        ) {
            cost.push(y - x);
        }
        if let (Some(x), Some(y)) = (first.trial.agent_seconds, second.trial.agent_seconds) {
            seconds.push(y - x);
        }
    }
    comparison.p = mcnemar(comparison.only_a, comparison.only_b);
    comparison.cost = Difference::of(&cost);
    comparison.seconds = Difference::of(&seconds);

    comparison
}

/// The report: each variant's totals, then each comparison.
#[must_use]
pub fn render(summaries: &[Summary], comparisons: &[Comparison]) -> String {
    let mut out = String::from(
        "## Variants\n\n| variant | trials | passed | pass rate (95% CI) | broken | judge failed | mean cost | mean agent time | mean tokens in / out |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for s in summaries {
        let rate = s.pass_rate.map_or_else(
            || "–".into(),
            |ci| {
                let scored = s.trials - s.broken - s.judge_failed;
                format!(
                    "{:.0}% ({:.0}–{:.0}%)",
                    100.0 * to_f64(s.passed as u64) / to_f64(scored as u64),
                    100.0 * ci.low,
                    100.0 * ci.high
                )
            },
        );
        let _ = writeln!(
            out,
            "| {} | {} | {} | {rate} | {} | {} | {} | {} | {} / {} |",
            s.variant,
            s.trials,
            s.passed,
            s.broken,
            s.judge_failed,
            match (s.mean_cost, s.unknown_cost) {
                (None, _) => "–".into(),
                (Some(c), 0) => format!("${c:.4}"),
                (Some(c), unknown) => format!("${c:.4} ({unknown} unknown)"),
            },
            s.mean_seconds
                .map_or_else(|| "–".into(), |t| format!("{t:.0} s")),
            s.mean_input_tokens
                .map_or_else(|| "–".into(), |t| format!("{t:.0}")),
            s.mean_output_tokens
                .map_or_else(|| "–".into(), |t| format!("{t:.0}")),
        );
    }

    for c in comparisons {
        let _ = write!(
            out,
            "\n## {} vs {}\n\n{} task-and-round pairs both scored: both passed {}, only {} {}, only {} {}, neither {}.\n\n| measure | {} minus {} | 95% CI | significant |\n|---|---|---|---|\n",
            c.b, c.a, c.pairs, c.both, c.a, c.only_a, c.b, c.only_b, c.neither, c.b, c.a
        );
        let _ = writeln!(
            out,
            "| pass rate | {:+.1} pts | McNemar p = {:.3} | {} |",
            100.0 * c.pass_difference(),
            c.p,
            if c.p < 0.05 { "yes" } else { "no" }
        );
        for (name, difference, unit) in [
            ("cost per trial", &c.cost, "$"),
            ("agent time", &c.seconds, "s"),
        ] {
            let Some(d) = difference else {
                let _ = writeln!(out, "| {name} | – | – | – |");
                continue;
            };
            let value = |v: f64| {
                if unit == "s" {
                    format!("{v:+.1} s")
                } else {
                    format!("{v:+.4} $")
                }
            };
            let _ = writeln!(
                out,
                "| {name} | {} | {} | {} |",
                value(d.mean),
                d.interval.map_or_else(
                    || "–".into(),
                    |i| format!("{} to {}", value(i.low), value(i.high))
                ),
                d.interval
                    .map_or("–", |i| if i.excludes_zero() { "yes" } else { "no" })
            );
        }
    }

    out
}

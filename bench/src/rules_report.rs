//! Which rules earn their keep: what each rule and permission contract cost
//! in the reference variant (judge questions, judge time), and for each
//! ablation variant, which leaves some out, the paired change in accuracy,
//! cost and speed, over every pair and over the pairs where the left-out rule
//! said yes in the reference trial, the only ones it could have changed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::audit::RuleMetrics;
use crate::compare::{self, Comparison, Prices, Sample, bootstrap_mean};
use crate::harbor_run::Plan;
use crate::stats::{mean_f64, to_f64};

/// Characters per token, to estimate what the judge bills for a rule.
const CHARS_PER_TOKEN: f64 = 4.0;

/// The rules section of a Harbor report; empty when no trial ran Chauffeur
/// with a rule asked and no variant leaves one out.
#[must_use]
pub fn render(samples: &[Sample], plan: &Plan, prices: Prices) -> String {
    let Some(reference) = reference(samples, plan) else {
        return String::new();
    };
    let mut out = String::new();
    rules_table(&mut out, samples, &reference);

    // Only a variant that leaves out rules or contracts is an ablation here.
    let ablations = plan.left_out.iter().filter(|(_, items)| {
        items.iter().any(|item| {
            ["rules", "permission"]
                .iter()
                .any(|capability| covers(capability, item))
        })
    });
    for (variant, items) in ablations {
        let fired: BTreeSet<(String, usize)> = of(samples, &reference)
            .filter(|s| {
                s.trial.chauffeur.as_ref().is_some_and(|metrics| {
                    metrics.rules.iter().any(|(key, rule)| {
                        rule.yes > 0 && items.iter().any(|item| covers(item, key))
                    })
                })
            })
            .map(|s| (s.trial.task.clone(), s.round))
            .collect();
        let only_fired: Vec<Sample> = samples
            .iter()
            .filter(|s| fired.contains(&(s.trial.task.clone(), s.round)))
            .cloned()
            .collect();

        let _ = write!(
            out,
            "\n## {variant}: without {}\n\n{variant} minus {reference}, per task-and-round pair. A positive cost or time means the rule saves it; a negative pass rate means the rule helps.\n\n| pairs | n | pass rate | cost per trial (95% CI) | agent time (95% CI) | judge time (95% CI) |\n|---|---|---|---|---|---|\n",
            items.join(", ")
        );
        for (scope, scoped) in [("all", samples), ("where it said yes", &only_fired[..])] {
            let comparison = compare::compare(scoped, &reference, variant, prices);
            let judge = judge_seconds(scoped, &reference, variant);
            row(&mut out, scope, &comparison, &judge);
        }
    }

    out
}

/// Whether leaving out `item` (`rules`, or `rules/<id>`) leaves out the rule
/// `key` (`rules/<id>`).
fn covers(item: &str, key: &str) -> bool {
    key == item
        || key
            .strip_prefix(item)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The variant every ablation is measured against: `full`, when it ran
/// Chauffeur. Without it there is no section, rather than one measured
/// against a variant that changes something else (such as `top-1`).
const REFERENCE: &str = "full";

fn reference(samples: &[Sample], plan: &Plan) -> Option<String> {
    (plan.variants.iter().any(|variant| variant == REFERENCE)
        && !plan.left_out.contains_key(REFERENCE)
        && of(samples, REFERENCE).any(|s| s.trial.chauffeur.is_some()))
    .then(|| REFERENCE.to_string())
}

/// The variant's scored trials: a reward to count, and a judge that worked.
/// The comparisons pair these alone, so every figure here is over them too.
fn of<'a>(samples: &'a [Sample], variant: &'a str) -> impl Iterator<Item = &'a Sample> + 'a {
    samples.iter().filter(move |s| {
        s.variant == variant && s.trial.reward.is_some() && !s.trial.judge_failed()
    })
}

fn rules_table(out: &mut String, samples: &[Sample], reference: &str) {
    let trials: Vec<&Sample> = of(samples, reference).collect();
    let mut totals: BTreeMap<&str, (RuleMetrics, usize, usize)> = BTreeMap::new();

    for s in &trials {
        let Some(metrics) = &s.trial.chauffeur else {
            continue;
        };
        for (key, rule) in &metrics.rules {
            let (total, asked_in, yes_in) = totals.entry(key).or_default();
            total.asked += rule.asked;
            total.yes += rule.yes;
            total.question_chars += rule.question_chars;
            total.judge_ms += rule.judge_ms;
            *asked_in += usize::from(rule.asked > 0);
            *yes_in += usize::from(rule.yes > 0);
        }
    }
    if totals.is_empty() {
        return;
    }
    let n = to_f64(trials.len() as u64);
    let _ = write!(
        out,
        "\n## Rules in {reference}\n\nPer trial, over {} scored trials. Judge tokens are estimated from the questions' wording ({CHARS_PER_TOKEN} characters a token), without the shared state.\n\n| rule | asked | said yes | trials it said yes in | judge time | judge tokens (est.) |\n|---|---|---|---|---|---|\n",
        trials.len()
    );
    let mut rows: Vec<_> = totals.into_iter().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1.0.judge_ms));
    for (key, (total, _, yes_in)) in rows {
        let _ = writeln!(
            out,
            "| {key} | {:.1} | {:.2} | {yes_in} | {:.0} ms | {:.0} |",
            to_f64(total.asked) / n,
            to_f64(total.yes) / n,
            to_f64(total.judge_ms) / n,
            to_f64(total.question_chars) / CHARS_PER_TOKEN / n,
        );
    }
}

/// Seconds of judge time, the variant's minus the reference's, per pair.
fn judge_seconds(samples: &[Sample], reference: &str, variant: &str) -> Vec<f64> {
    let index = |name: &str| -> BTreeMap<(String, usize), f64> {
        of(samples, name)
            .filter_map(|s| {
                let metrics = s.trial.chauffeur.as_ref()?;
                Some((
                    (s.trial.task.clone(), s.round),
                    to_f64(metrics.jev_elapsed_ms_total) / 1000.0,
                ))
            })
            .collect()
    };
    let (left, right) = (index(reference), index(variant));

    left.iter()
        .filter_map(|(key, before)| Some(right.get(key)? - before))
        .collect()
}

fn row(out: &mut String, scope: &str, c: &Comparison, judge: &[f64]) {
    let difference = |mean: Option<f64>, interval: Option<compare::Interval>, unit: &str| {
        let value = |v: f64| match unit {
            "$" => format!("{v:+.4} $"),
            _ => format!("{v:+.1} s"),
        };
        match mean {
            None => "–".to_string(),
            Some(mean) => format!(
                "{} ({})",
                value(mean),
                interval.map_or_else(
                    || "–".into(),
                    |i| format!("{} to {}", value(i.low), value(i.high))
                )
            ),
        }
    };
    let _ = writeln!(
        out,
        "| {scope} | {} | {} | {} | {} | {} |",
        c.pairs,
        if c.pairs == 0 {
            "–".to_string()
        } else {
            format!("{:+.1} pts (p = {:.3})", 100.0 * c.pass_difference(), c.p)
        },
        difference(
            c.cost.as_ref().map(|d| d.mean),
            c.cost.as_ref().and_then(|d| d.interval),
            "$"
        ),
        difference(
            c.seconds.as_ref().map(|d| d.mean),
            c.seconds.as_ref().and_then(|d| d.interval),
            "s"
        ),
        difference(
            (!judge.is_empty()).then(|| mean_f64(judge)),
            bootstrap_mean(judge),
            "s"
        ),
    );
}

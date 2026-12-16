//! The shipped JavaScript rules that still ask the judge decide exactly as
//! the JSON rules they replaced: both run through the engine on the same
//! seeded signals, and every question and delivery must match. The originals
//! are fixtures. Rules that code now decides alone are tested case by case in
//! shipped_code.rs, and their originals are gone from the fixtures.

use std::collections::BTreeMap;
use std::path::Path;

use chauffeur_capability_rules::{Rules, load_dir};
use chauffeur_core::{Answer, AnswerValue, Engine, Judging, Signal, SignalKind, Step};

/// Shipped rules that code decides alone, tested in shipped_code.rs instead.
const DECIDED_IN_CODE: &[&str] = &[
    "cat-to-read",
    "grep-recursive",
    "conventional-commits",
    "hand-rolled-patch",
    "prefer-cf-over-wrangler",
    "github-via-browser",
    "slack-via-browser",
    "twitter-via-browser",
    "jira-via-browser",
    "docs-before-source",
];

const SEQUENCES: u64 = 60;
const SIGNALS: usize = 40;

const TOOLS: &[&str] = &[
    "shell",
    "shell",
    "shell",
    "execute",
    "webfetch",
    "read",
    "grep",
    "glob",
    "subagent",
    "jira_transition_issue",
    "release",
];
const INPUTS: &[&str] = &[
    "cat src/main.rs",
    "grep -r parse src",
    "grep -rn parse .",
    "gh pr view 12",
    "git commit -m \"feat: add parser\"",
    "git commit -m 'wip stuff'",
    "git merge main",
    "curl https://api.github.com/repos/a/b/pulls",
    "https://github.com/a/b/pull/3",
    "jira issue list",
    "curl https://acme.atlassian.net/rest/api/2/issue/X-1",
    "wrangler tail",
    "wrangler deploy",
    "cf deploy",
    "npx wrangler secret put KEY",
    "slackcli send '#dev' hi",
    "curl https://slack.com/api/chat.postMessage",
    "twitter-cli post hi",
    "curl https://x.com/home",
    "{\"model\":\"cheap\",\"prompt\":\"look\"}",
    "{\"prompt\":\"look around\"}",
    "{\"command\":\"gh api repos\"}",
    "patch -p1 < fix.diff",
    "python3 - <<EOF\ns = s.replace('a', 'b')\nEOF",
    "sed -n 1,20p src/lib.rs",
    "README.md",
    "src/lib.rs",
    "docs/guide.md",
    "",
];
const RESULTS: &[&str] = &[
    "",
    "3 tests failed",
    "CONFLICT (content): Merge conflict in src/lib.rs",
    "<<<<<<< HEAD",
    "ok",
];
const TEXTS: &[&str] = &[
    "ship it",
    "fix the parser",
    "test the opencode session flow",
    "which option do you want?",
    "Done. Should I also update the docs?",
    "",
];
const EVENTS: &[(&str, &str)] = &[
    ("github", "merged"),
    ("github", "comment"),
    ("github", "opened"),
    ("jira", "comment"),
    ("jira", "transitioned"),
    ("slack", "message"),
];

/// A small seeded generator, so the test needs no dependency.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next()).unwrap() % n
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

fn signal(random: &mut Seeded, at: u64) -> Signal {
    let kind = match random.below(10) {
        0..=4 => SignalKind::ToolResult {
            tool: random.pick(TOOLS).into(),
            ok: random.chance(80),
            workspace: "/work/app".into(),
            subagent: random.chance(20),
            input: random.pick(INPUTS).into(),
            error: String::new(),
            user_request: random.pick(TEXTS).into(),
            evidence: random.pick(RESULTS).into(),
            candidates: Vec::new(),
        },
        5 | 6 => SignalKind::TurnEnd {
            workspace: "/work/app".into(),
            subagent: random.chance(20),
            user_request: random.pick(TEXTS).into(),
            summary: random.pick(TEXTS).into(),
            todos: Vec::new(),
        },
        7 | 8 => {
            let (source, kind) = EVENTS[random.below(EVENTS.len())];
            SignalKind::IntegrationEvent {
                source: source.into(),
                kind: kind.into(),
                summary: "an event".into(),
                body: String::new(),
                actionable: random.chance(50),
                monitor: String::new(),
            }
        }
        _ => SignalKind::UserMessage {
            text: random.pick(TEXTS).into(),
            first_in_context: random.chance(30),
            skills: Vec::new(),
            tools: Vec::new(),
            model: None,
            code_mode: Vec::new(),
            workspace: "/work/app".into(),
            ranking: Vec::new(),
            matched: 0,
        },
    };

    Signal {
        agent_id: "ses".into(),
        at,
        kind,
    }
}

/// The fewest times each rule must be asked over all seeds; the least asked is
/// asked 34 times, so a generator change that starves a rule fails here.
const MIN_ASKED: usize = 30;

/// The same answer for a question wherever it is asked.
fn answer(question: &str, signal: usize) -> Answer {
    let hash = question.bytes().fold(signal as u64, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u64::from(byte))
    });

    Answer {
        id: question.to_string(),
        value: AnswerValue::Noul([0.1, 0.5, 0.9][usize::try_from(hash % 3).unwrap()]),
        confidence: Some(0.9),
    }
}

/// What the engine asked and delivered for each signal.
fn transcript(
    engine: &mut Engine,
    signals: &[Signal],
    asked: &mut BTreeMap<String, usize>,
) -> Vec<String> {
    signals
        .iter()
        .enumerate()
        .map(|(index, signal)| {
            let mut lines = Vec::new();
            let mut step = engine.begin(signal).unwrap();

            loop {
                match step {
                    Step::Done(effects) => {
                        lines.push(format!("{effects:?}"));
                        break;
                    }
                    Step::Ask { questions, .. } => {
                        let ids: Vec<String> = questions.iter().map(|q| q.id.clone()).collect();
                        for id in &ids {
                            if let Some(rule) = id
                                .strip_prefix("rules/")
                                .and_then(|id| id.split('/').next())
                            {
                                *asked.entry(rule.to_string()).or_default() += 1;
                            }
                        }
                        // Each question in full (its wording, thresholds and
                        // kind), not just its ID.
                        lines.push(format!("asked {questions:?}"));
                        step =
                            engine.finish(Ok(ids.iter().map(|id| answer(id, index)).collect()), 1);
                    }
                }
            }

            lines.join("; ")
        })
        .collect()
}

/// The rules in `folder` that have an original among the fixtures.
fn engine(folder: &Path, originals: &[String]) -> Engine {
    let rules = load_dir(folder)
        .unwrap()
        .into_iter()
        .filter(|rule| originals.contains(&rule.id))
        .collect();

    Engine::hosted(vec![Box::new(Judging::new(Rules::new(rules)))]).unwrap()
}

#[test]
fn every_shipped_rule_is_compared_or_decided_in_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let originals: Vec<String> = load_dir(&root.join("tests/fixtures/json"))
        .unwrap()
        .into_iter()
        .map(|rule| rule.id)
        .collect();

    for rule in load_dir(&root.join("../../skills/rules")).unwrap() {
        assert!(
            originals.contains(&rule.id) != DECIDED_IN_CODE.contains(&rule.id.as_str()),
            "{} needs exactly one of a JSON original or a place in DECIDED_IN_CODE",
            rule.id
        );
    }
}

#[test]
fn the_shipped_javascript_rules_decide_as_their_json_originals() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let originals = root.join("tests/fixtures/json");
    let shipped = root.join("../../skills/rules");
    let mut asked = BTreeMap::new();
    let ids: Vec<String> = load_dir(&originals)
        .unwrap()
        .into_iter()
        .map(|rule| rule.id)
        .collect();

    for seed in 0..SEQUENCES {
        let mut random = Seeded(seed);
        let mut at = 0;
        let signals: Vec<Signal> = (0..SIGNALS)
            .map(|_| {
                at += 1 + random.next() % 90;
                signal(&mut random, at)
            })
            .collect();

        let json = transcript(
            &mut engine(&originals, &ids),
            &signals,
            &mut BTreeMap::new(),
        );
        let js = transcript(&mut engine(&shipped, &ids), &signals, &mut asked);

        for (index, (json, js)) in json.iter().zip(&js).enumerate() {
            assert_eq!(
                js, json,
                "seed {seed}, signal {index}: {:?}",
                signals[index]
            );
        }
    }

    // Every rule was reached, so none passes by never being asked.
    for id in ids {
        assert!(
            asked.get(&id).copied().unwrap_or(0) >= MIN_ASKED,
            "{id} was asked fewer than {MIN_ASKED} times: {asked:?}"
        );
    }
}

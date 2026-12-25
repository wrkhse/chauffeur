//! Permission capability: every loaded skill contract that matches a
//! permission request checks its deterministic evidence, lets its code decide
//! when it has `decide`, else asks its one typed question, and the most
//! restrictive outcome answers the host.

mod config;
pub mod contract;
mod evidence;

use std::collections::HashMap;

use chauffeur_core::{
    Answer, Capability, ChoiceOption, Effect, Facts, PermissionDecision, PipeStep, Plan, Question,
    QuestionKind, Round, RunId, Signal, SignalKind, Situation, Template,
};

pub use config::{PermissionConfig, PermissionTexts};
use contract::{Branch, DecisionQuestion, Effect as OutcomeEffect, Outcome, QuestionType};
pub use contract::{Skill, load_skill, load_skills};

pub const ID: &str = "permission";
/// The host event every permission request arrives as.
pub const EVENT: &str = "permission.evaluate";
const MAX_COOLDOWNS: usize = 4_096;
/// Runs waiting on Jev whose code decisions are kept; past this the oldest
/// is dropped, and its contracts decide again when it resumes.
const MAX_RUNS: usize = 1_024;

/// What each JavaScript contract's `decide` settled for one request, by
/// contract ID: a branch, none (ask Jev), or a failure.
type Decisions = HashMap<String, Result<Option<Branch>, ()>>;

pub struct Permission {
    contracts: Vec<Skill>,
    config: PermissionConfig,
    /// Last evaluation time per (agent, contract).
    cooldowns: HashMap<(String, String), u64>,
    /// Each run's code decisions, made once in `start` and read in `resume`.
    decisions: HashMap<RunId, Decisions>,
}

/// How a contract was resolved for one request.
enum Judgment<'a> {
    /// No question was asked (settled by evidence or cooldown).
    NotAsked,
    Failed,
    Answered(&'a [Answer]),
}

impl Permission {
    /// Enforce `contracts`, wording questions as shipped.
    #[must_use]
    pub fn new(contracts: Vec<Skill>) -> Self {
        Self {
            contracts,
            config: PermissionConfig::default(),
            cooldowns: HashMap::new(),
            decisions: HashMap::new(),
        }
    }

    /// This capability with `config`'s wording.
    #[must_use]
    pub fn with_config(mut self, config: PermissionConfig) -> Self {
        self.config = config;
        self
    }

    /// Contracts for `action` that judge what the host decided: most judge
    /// only what it would ask about; a guard may also judge what it allows.
    fn matching(&self, action: &str, host: PermissionDecision) -> Vec<&Skill> {
        self.contracts
            .iter()
            .filter(|skill| {
                let conditions = &skill.match_conditions;

                conditions.events.iter().any(|event| event == EVENT)
                    && conditions.actions.iter().any(|allowed| allowed == action)
                    && conditions.host_decisions.contains(&host)
            })
            .collect()
    }

    fn cooling(&self, agent_id: &str, skill: &Skill, at: u64) -> bool {
        self.cooldowns
            .get(&(agent_id.to_string(), skill.identity.id.clone()))
            .is_some_and(|last| at.saturating_sub(*last) < skill.cooldown_seconds)
    }

    /// Each matching contract's outcome for this request, plus the contracts
    /// that must be recorded against their cooldown.
    fn outcomes<'a>(
        &'a self,
        signal: &Signal,
        (action, host): (&str, PermissionDecision),
        judgment: &Judgment<'_>,
        decisions: &Decisions,
    ) -> (Vec<&'a Outcome>, Vec<String>) {
        let evidence = evidence::collect(&signal.kind);
        let mut outcomes = Vec::new();
        let mut record = Vec::new();

        for skill in self.matching(action, host) {
            let id = skill.identity.id.clone();

            if !contract::missing_evidence(skill, &evidence).is_empty() {
                outcomes.push(&skill.outcomes.missing_evidence);
                record.push(id);
            } else if self.cooling(&signal.agent_id, skill, signal.at) {
                outcomes.push(&skill.outcomes.cooldown);
            } else {
                // A decision start made holds. One that is gone (a run resumed
                // after a restart, or dropped at the cap) is made again: a
                // judge failure in its place could lose a deny the code settled.
                let decision = decisions
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| decided(skill, &signal.kind));
                outcomes.push(match decision {
                    Ok(Some(branch)) => outcome(skill, branch),
                    Ok(None) => judged(skill, judgment),
                    Err(()) => &skill.outcomes.judge_failure,
                });
                record.push(id);
            }
        }

        (outcomes, record)
    }

    fn record(&mut self, agent_id: &str, contracts: Vec<String>, at: u64) {
        for id in contracts {
            let key = (agent_id.to_string(), id);

            if !self.cooldowns.contains_key(&key) && self.cooldowns.len() >= MAX_COOLDOWNS {
                self.cooldowns.clear();
            }

            self.cooldowns.insert(key, at);
        }
    }

    fn answer(
        &mut self,
        signal: &Signal,
        request: (&str, PermissionDecision),
        judgment: &Judgment<'_>,
        decisions: &Decisions,
    ) -> Vec<Effect> {
        let (outcomes, record) = self.outcomes(signal, request, judgment, decisions);
        let effect = combine(&signal.agent_id, &outcomes);

        self.record(&signal.agent_id, record, signal.at);

        effect.into_iter().collect()
    }
}

impl Capability for Permission {
    fn save(&self) -> Option<serde_json::Value> {
        serde_json::to_value(self.cooldowns.iter().collect::<Vec<_>>()).ok()
    }

    fn load(&mut self, state: serde_json::Value) {
        if let Ok(cooldowns) = serde_json::from_value::<Vec<((String, String), u64)>>(state) {
            self.cooldowns = cooldowns.into_iter().take(MAX_COOLDOWNS).collect();
        }
    }

    fn id(&self) -> &str {
        ID
    }

    /// Permission keeps nothing between rounds: [`Capability::resume`] reads
    /// the request again, so its runs need no memory.
    fn start(&mut self, run: RunId, _: &Situation, signal: &Signal) -> Plan {
        // A host denial always stands; only its asks and allows are judged.
        let Some((action, host)) =
            request(signal).filter(|(_, host)| *host != PermissionDecision::Deny)
        else {
            return Plan::Skip;
        };
        let evidence = evidence::collect(&signal.kind);
        let open: Vec<&Skill> = self
            .matching(action, host)
            .into_iter()
            .filter(|skill| contract::missing_evidence(skill, &evidence).is_empty())
            .filter(|skill| !self.cooling(&signal.agent_id, skill, signal.at))
            .collect();
        // Each contract's code runs once per request; resume reads its answer.
        let decisions: Decisions = open
            .iter()
            .filter(|skill| skill.script.is_some())
            .map(|skill| (skill.identity.id.clone(), decided(skill, &signal.kind)))
            .collect();
        let questions: Vec<Question> = open
            .into_iter()
            // Code that settles the request, or fails, asks nothing.
            .filter(|skill| {
                decisions
                    .get(&skill.identity.id)
                    .is_none_or(|decision| *decision == Ok(None))
            })
            .map(|skill| question(&self.config.texts.question, skill, &signal.kind))
            .collect();

        if questions.is_empty() {
            return match self.answer(signal, (action, host), &Judgment::NotAsked, &decisions) {
                effects if effects.is_empty() => Plan::Skip,
                effects => Plan::Settled(effects),
            };
        }

        // Run IDs only grow, so the smallest is the oldest.
        if self.decisions.len() >= MAX_RUNS
            && let Some(oldest) = self.decisions.keys().min().copied()
        {
            self.decisions.remove(&oldest);
        }
        self.decisions.insert(run, decisions);

        Plan::Ask(questions)
    }

    fn resume(&mut self, run: RunId, signal: &Signal, outcome: &Round<'_>, _: usize) -> PipeStep {
        let decisions = self.decisions.remove(&run).unwrap_or_default();
        let Some(request) = request(signal) else {
            return PipeStep::Done(Vec::new());
        };
        let judgment = outcome.answers.map_or(Judgment::Failed, Judgment::Answered);

        PipeStep::Done(self.answer(signal, request, &judgment, &decisions))
    }

    fn cancel(&mut self, run: RunId) {
        self.decisions.remove(&run);
    }
}

/// A permission request's action and the host's own decision.
fn request(signal: &Signal) -> Option<(&str, PermissionDecision)> {
    match &signal.kind {
        SignalKind::PermissionRequest {
            action,
            host_decision,
            ..
        } => Some((action.as_str(), *host_decision)),
        _ => None,
    }
}

fn judged<'a>(skill: &'a Skill, judgment: &Judgment<'_>) -> &'a Outcome {
    let branch = match judgment {
        Judgment::Answered(answers) => answers
            .iter()
            .find(|answer| answer.id == skill.identity.id)
            .and_then(|answer| contract::resolve_branch(skill, answer).ok()),
        Judgment::NotAsked | Judgment::Failed => None,
    };

    branch.map_or(&skill.outcomes.judge_failure, |branch| {
        outcome(skill, branch)
    })
}

const fn outcome(skill: &Skill, branch: Branch) -> &Outcome {
    match branch {
        Branch::Positive => &skill.outcomes.positive,
        Branch::Negative => &skill.outcomes.negative,
        Branch::Uncertain => &skill.outcomes.uncertain,
    }
}

/// The branch a JavaScript contract's `decide` settles for this request; an
/// error is logged and is a judge failure.
fn decided(skill: &Skill, request: &SignalKind) -> Result<Option<Branch>, ()> {
    if skill.script.is_none() {
        return Ok(None);
    }

    skill.decide(&facts(request)).map_err(|error| {
        eprintln!("chauffeur: contract {}: {error}", skill.identity.id);
    })
}

/// What a contract's `decide` sees: the request and its exact evidence.
fn facts(request: &SignalKind) -> serde_json::Value {
    let SignalKind::PermissionRequest {
        action,
        resources,
        request: text,
        workspace,
        user_requests,
        host_decision,
        call,
    } = request
    else {
        return serde_json::Value::Null;
    };

    serde_json::json!({
        "action": action,
        "resources": resources
            .iter()
            .map(|resource| serde_json::json!({ "requested": resource.requested, "resolved": resource.resolved }))
            .collect::<Vec<_>>(),
        "request": text,
        "workspace": workspace,
        "user_requests": user_requests,
        "host_decision": host_decision,
        "evidence": evidence::collect(request),
        "commands": commands(action, resources),
        "command": call.command,
        "workdir": call.workdir,
    })
}

/// A shell request's commands, read from each resource the host split the
/// command line into; none for other actions.
fn commands(
    action: &str,
    resources: &[chauffeur_core::Resource],
) -> Vec<chauffeur_core::shell::Command> {
    if !matches!(action, "shell" | "bash") {
        return Vec::new();
    }
    resources
        .iter()
        .flat_map(|resource| chauffeur_core::shell::commands(&resource.requested))
        .collect()
}

/// The most restrictive outcome wins: deny, then ask, then allow. Prompt and
/// remind outcomes ask, carrying their reminder. Abstentions are left out;
/// when every outcome abstains, the host decides.
fn combine(agent_id: &str, outcomes: &[&Outcome]) -> Option<Effect> {
    let chosen = outcomes
        .iter()
        .filter(|outcome| outcome.effect != OutcomeEffect::Abstain)
        .min_by_key(|outcome| rank(outcome.effect))?;
    let decision = match chosen.effect {
        OutcomeEffect::Allow => PermissionDecision::Allow,
        OutcomeEffect::Deny => PermissionDecision::Deny,
        OutcomeEffect::Ask | OutcomeEffect::Prompt | OutcomeEffect::Remind => {
            PermissionDecision::Ask
        }
        OutcomeEffect::Abstain => return None,
    };
    let message = (decision != PermissionDecision::Allow).then(|| {
        chosen
            .reminder
            .clone()
            .unwrap_or_else(|| chosen.message.clone())
    });

    Some(Effect::Permission {
        agent_id: agent_id.to_string(),
        decision,
        message,
    })
}

fn rank(effect: OutcomeEffect) -> u8 {
    match effect {
        OutcomeEffect::Deny => 0,
        OutcomeEffect::Ask | OutcomeEffect::Prompt | OutcomeEffect::Remind => 1,
        OutcomeEffect::Allow => 2,
        OutcomeEffect::Abstain => 3,
    }
}

/// The contract's question about this request. The request itself comes
/// first: Jev otherwise looks for it in the recent activity, where an earlier
/// request can pass for this one.
fn question(template: &Template, skill: &Skill, request: &SignalKind) -> Question {
    let decision: &DecisionQuestion = &skill.decision;
    let kind = match decision.kind {
        QuestionType::Choice => QuestionKind::Choice {
            options: decision
                .criteria
                .iter()
                .map(|criterion| ChoiceOption {
                    value: criterion.value.clone(),
                    description: criterion.description.clone(),
                })
                .collect(),
        },
        QuestionType::Score => QuestionKind::Score {
            levels: decision
                .criteria
                .iter()
                .map(|criterion| criterion.value.clone())
                .collect(),
        },
        QuestionType::Noul => QuestionKind::Noul,
    };

    let (action, resources) = this_request(request);

    Question {
        id: skill.identity.id.clone(),
        instructions: template.render(&[
            ("action", action),
            ("resources", &resources),
            ("instructions", &decision.instructions),
        ]),
        kind,
        facts: Facts::new(),
        second_opinion: Default::default(),
    }
}

/// The request's action and its resolved resources, comma separated.
fn this_request(request: &SignalKind) -> (&str, String) {
    let SignalKind::PermissionRequest {
        action, resources, ..
    } = request
    else {
        return ("", String::new());
    };
    let targets: Vec<&str> = resources
        .iter()
        .map(|resource| resource.resolved.as_str())
        .collect();

    (action.as_str(), targets.join(", "))
}

#[cfg(test)]
mod tests {
    use chauffeur_core::{AnswerValue, Resource};

    use super::*;

    /// The shipped write guard with a `decide` that leaves every request to Jev.
    fn guard() -> Skill {
        guard_deciding("null")
    }

    /// The shipped write guard whose `decide` returns `answer`.
    fn guard_deciding(answer: &str) -> Skill {
        let folder =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
        let shipped = load_skills(&folder)
            .unwrap()
            .into_iter()
            .find(|skill| skill.identity.id == "shell-file-write-guard")
            .unwrap();
        let fields = serde_json::to_string(&shipped).unwrap();
        let source = format!("const c = {fields}; c.decide = () => {answer}; export default c;");

        Skill::from_js("guard.js", &source).unwrap()
    }

    fn shell() -> Signal {
        Signal {
            agent_id: "ses".into(),
            at: 1,
            kind: SignalKind::PermissionRequest {
                action: "shell".into(),
                resources: vec![Resource {
                    requested: "python3 rewrite.py".into(),
                    resolved: "python3 rewrite.py".into(),
                }],
                request: String::new(),
                workspace: "/work/app".into(),
                user_requests: Vec::new(),
                host_decision: PermissionDecision::Ask,
                call: Default::default(),
            },
        }
    }

    #[test]
    fn decide_runs_once_and_its_answer_holds_for_the_run() {
        let mut permission = Permission::new(vec![guard()]);
        let run = RunId(7);
        let Plan::Ask(questions) = permission.start(run, &Situation::default(), &shell()) else {
            panic!("decide returned null, so Jev is asked");
        };

        // Had resume called decide again it would get null and use Jev's yes,
        // which denies; it reads the decision start made instead.
        permission
            .decisions
            .get_mut(&run)
            .unwrap()
            .insert("shell-file-write-guard".into(), Ok(Some(Branch::Negative)));
        let answers: Vec<Answer> = questions
            .iter()
            .map(|question| Answer {
                id: question.id.clone(),
                value: AnswerValue::Noul(0.95),
                confidence: Some(0.9),
            })
            .collect();
        let PipeStep::Done(effects) =
            permission.resume(run, &shell(), &Round::answers(Some(&answers)), 1)
        else {
            panic!("one round");
        };

        assert!(effects.is_empty(), "{effects:?}");
        assert!(permission.decisions.is_empty());

        // A run whose decisions are gone (a restart, or the cap) decides again
        // rather than fail: the guard's deny holds.
        let mut restarted = Permission::new(vec![guard_deciding(r#""positive""#)]);
        let PipeStep::Done(effects) =
            restarted.resume(RunId(9), &shell(), &Round::answers(Some(&[])), 1)
        else {
            panic!("one round");
        };
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::Permission {
                    decision: PermissionDecision::Deny,
                    ..
                }
            )),
            "{effects:?}"
        );

        // At the cap only the oldest run's decisions go.
        let mut full = Permission::new(vec![guard()]);
        for id in 0..MAX_RUNS as u64 {
            full.decisions.insert(RunId(id + 10), Decisions::new());
        }
        let _ = full.start(RunId(5_000), &Situation::default(), &shell());
        assert_eq!(full.decisions.len(), MAX_RUNS);
        assert!(!full.decisions.contains_key(&RunId(10)));
        assert!(full.decisions.contains_key(&RunId(11)));
        assert!(full.decisions.contains_key(&RunId(5_000)));

        // A cancelled run forgets its decisions too.
        let _ = permission.start(RunId(8), &Situation::default(), &shell());
        permission.cancel(RunId(8));
        assert!(permission.decisions.is_empty());
    }
}

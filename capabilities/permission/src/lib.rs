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

pub struct Permission {
    contracts: Vec<Skill>,
    config: PermissionConfig,
    /// Last evaluation time per (agent, contract).
    cooldowns: HashMap<(String, String), u64>,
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
                outcomes.push(match decided(skill, &signal.kind) {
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
    ) -> Vec<Effect> {
        let (outcomes, record) = self.outcomes(signal, request, judgment);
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
    fn start(&mut self, _: RunId, _: &Situation, signal: &Signal) -> Plan {
        // A host denial always stands; only its asks and allows are judged.
        let Some((action, host)) =
            request(signal).filter(|(_, host)| *host != PermissionDecision::Deny)
        else {
            return Plan::Skip;
        };
        let evidence = evidence::collect(&signal.kind);
        let questions: Vec<Question> = self
            .matching(action, host)
            .into_iter()
            .filter(|skill| contract::missing_evidence(skill, &evidence).is_empty())
            .filter(|skill| !self.cooling(&signal.agent_id, skill, signal.at))
            // Code that settles the request, or fails, asks nothing.
            .filter(|skill| matches!(decided(skill, &signal.kind), Ok(None)))
            .map(|skill| question(&self.config.texts.question, skill, &signal.kind))
            .collect();

        if questions.is_empty() {
            return match self.answer(signal, (action, host), &Judgment::NotAsked) {
                effects if effects.is_empty() => Plan::Skip,
                effects => Plan::Settled(effects),
            };
        }

        Plan::Ask(questions)
    }

    fn resume(&mut self, _: RunId, signal: &Signal, outcome: &Round<'_>, _: usize) -> PipeStep {
        let Some(request) = request(signal) else {
            return PipeStep::Done(Vec::new());
        };
        let judgment = outcome.answers.map_or(Judgment::Failed, Judgment::Answered);

        PipeStep::Done(self.answer(signal, request, &judgment))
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
    })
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

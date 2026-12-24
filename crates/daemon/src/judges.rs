//! Which judge answers each ask, from `judge.json`'s `routes`, and the facts
//! judge the engine runs in place, from its JavaScript rules (shipped, and
//! yours in `facts/`). System One and System Two run on the scheduler's
//! workers; the facts judge decides from a question's facts, inside the engine.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use chauffeur_core::{Routes, SYSTEM_ONE, SYSTEM_TWO, load_layered};
use chauffeur_judge_facts::{FactsJudge, NAME as FACTS};
use serde::Deserialize;
use serde::de::IgnoredAny;

/// The shipped routes and rules, in the same file as System Two's profiles.
const SHIPPED: &str = include_str!("../../../skills/config/judge.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JudgeFile {
    #[serde(default)]
    routes: BTreeMap<String, String>,
    /// The facts judge's rules were JSON here; they are JavaScript now.
    #[serde(default)]
    facts: Option<IgnoredAny>,
    /// Read by [`crate::reasoning`].
    #[serde(default)]
    #[expect(dead_code, reason = "System Two's profiles are read where they run")]
    system_two: IgnoredAny,
    /// Read by [`crate::judge`].
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "System One's models are read where its judge is built"
    )]
    system_one: IgnoredAny,
}

/// The routes, from the shipped `judge.json` overlaid by yours in
/// `config_dir`, and the facts judge, with your rules in `config_dir/facts/`.
///
/// # Errors
///
/// An unreadable or invalid file or rule; a `facts` block in `judge.json`; a
/// route to a judge that does not exist; or a route to the facts judge for a
/// question it has no rule for.
pub(crate) fn load(config_dir: &Path) -> Result<(Routes, FactsJudge), String> {
    let path = config_dir.join("judge.json");
    let file = load_layered::<JudgeFile>(SHIPPED, &path)?;
    let at = |error: String| format!("{}: {error}", path.display());
    if file.facts.is_some() {
        return Err(at(format!(
            "facts rules are JavaScript now: write each as {}/<name>.js (see docs/judges.md)",
            config_dir.join("facts").display()
        )));
    }
    let facts = FactsJudge::load(&config_dir.join("facts"))?;

    for (id, judge) in &file.routes {
        if ![SYSTEM_ONE, SYSTEM_TWO, FACTS].contains(&judge.as_str()) {
            return Err(at(format!(
                "routes.{id} names {judge}; judges: {SYSTEM_ONE}, {SYSTEM_TWO}, {FACTS}"
            )));
        }

        if judge == FACTS && !facts.has(id) {
            return Err(at(format!(
                "routes.{id} goes to {FACTS}, which has no rule for it"
            )));
        }
    }

    Ok((
        Routes::new(file.routes.into_iter().collect::<HashMap<_, _>>()),
        facts,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str, json: Option<&str>) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("chauffeur-judges-{}-{name}", std::process::id()));

        std::fs::create_dir_all(&dir).unwrap();
        if let Some(json) = json {
            std::fs::write(dir.join("judge.json"), json).unwrap();
        }
        dir
    }

    #[test]
    fn the_shipped_file_loads_without_routes_to_the_facts_judge() {
        let (routes, _) = load(&dir("shipped", None)).unwrap();

        assert_eq!(routes.question("skill-exposure/x"), SYSTEM_ONE);
    }

    #[test]
    fn a_route_to_an_unknown_judge_or_a_missing_rule_is_an_error() {
        let unknown = dir("unknown", Some(r#"{ "routes": { "x/y": "oracle" } }"#));
        let ruleless = dir("ruleless", Some(r#"{ "routes": { "x/y": "facts" } }"#));

        assert!(load(&unknown).unwrap_err().contains("oracle"));
        assert!(load(&ruleless).unwrap_err().contains("no rule"));

        let old = dir(
            "old-facts",
            Some(r#"{ "facts": { "x/y": { "all": [] } } }"#),
        );
        assert!(
            load(&old)
                .unwrap_err()
                .contains("facts rules are JavaScript now")
        );
    }

    #[test]
    fn your_facts_rule_answers_your_route() {
        let path = dir("yours", Some(r#"{ "routes": { "x/y": "facts" } }"#));
        std::fs::create_dir_all(path.join("facts")).unwrap();
        std::fs::write(
            path.join("facts/y.js"),
            "export default { id: 'x/y', answer(facts) { return facts.n > 1; } };",
        )
        .unwrap();
        let (routes, facts) = load(&path).unwrap();

        assert_eq!(routes.question("x/y"), FACTS);
        assert!(facts.has("x/y"));
    }
}

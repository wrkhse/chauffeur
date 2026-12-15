//! Orders a prompt's skills by the words they share with it: BM25 over each
//! skill's name and description, stemmed with Snowball's English (Porter2)
//! stemmer so "deployed" meets "deployment" and "migrate" meets "migration",
//! with irregular forms ("wrote" meets "writing") and a few short forms ("gh",
//! "pr", "docs") read as the words they stand for. On the `bench/ask` ranking
//! sets it ranked the needed skill as well as the embedding service, in well
//! under a millisecond and with no service to run.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use chauffeur_core::CatalogEntry;
use rust_stemmers::{Algorithm, Stemmer};

/// How fast a word's weight saturates as it repeats in one skill.
const K1: f32 = 1.2;
/// How much a long description's matches are discounted.
const B: f32 = 0.75;
/// Words too common in requests and descriptions to tell skills apart.
const STOP: &[&str] = &[
    "a", "all", "an", "and", "any", "are", "as", "at", "be", "by", "can", "do", "does", "for",
    "from", "how", "i", "in", "is", "it", "its", "me", "my", "of", "on", "or", "so", "that", "the",
    "this", "to", "use", "what", "when", "which", "why", "will", "with", "you", "your",
];
/// Irregular forms, read as the word whose forms they are. Forms that are
/// also common words of their own ("left", "led", "saw", "ate") stay out.
const IRREGULAR: &[(&str, &str)] = &[
    ("began", "begin"),
    ("begun", "begin"),
    ("bought", "buy"),
    ("broke", "break"),
    ("broken", "break"),
    ("built", "build"),
    ("chose", "choose"),
    ("chosen", "choose"),
    ("gave", "give"),
    ("given", "give"),
    ("hid", "hide"),
    ("hidden", "hide"),
    ("kept", "keep"),
    ("made", "make"),
    ("ran", "run"),
    ("seen", "see"),
    ("sent", "send"),
    ("spun", "spin"),
    ("taken", "take"),
    ("thought", "think"),
    ("took", "take"),
    ("written", "write"),
    ("wrote", "write"),
];
/// Short forms, read as the words they stand for.
const SHORT_FORMS: &[(&str, &[&str])] = &[
    ("cf", &["cloudflare"]),
    ("config", &["configuration"]),
    ("configs", &["configuration"]),
    ("db", &["database"]),
    ("dbs", &["database"]),
    ("doc", &["documentation"]),
    ("docs", &["documentation"]),
    ("env", &["environment"]),
    ("gh", &["github"]),
    ("js", &["javascript"]),
    ("k8s", &["kubernetes"]),
    ("msg", &["message"]),
    ("msgs", &["message"]),
    ("pr", &["pull", "request"]),
    ("prs", &["pull", "request"]),
    ("repo", &["repository"]),
    ("repos", &["repository"]),
    ("ts", &["typescript"]),
];

/// Skill texts already split into terms: the catalog barely changes between
/// prompts, and stemming every description again doubled a ranking's time.
static DOCUMENTS: Mutex<Option<HashMap<String, Vec<String>>>> = Mutex::new(None);
/// Texts kept at most; past it the cache starts over.
const MAX_DOCUMENTS: usize = 4096;

/// Skill IDs, the best word match for `query` first; skills sharing no word
/// with it follow in catalog order.
#[cfg(test)]
fn order(query: &str, catalog: &[CatalogEntry]) -> Vec<String> {
    ranked(query, catalog).0
}

/// `order`, and how many of its leading skills share a word with `query`.
pub(super) fn ranked(query: &str, catalog: &[CatalogEntry]) -> (Vec<String>, usize) {
    let stemmer = Stemmer::create(Algorithm::English);
    let documents: Vec<Vec<String>> = {
        let mut cache = DOCUMENTS.lock().unwrap_or_else(PoisonError::into_inner);
        let cache = cache.get_or_insert_with(HashMap::new);

        if cache.len() > MAX_DOCUMENTS {
            cache.clear();
        }

        catalog
            .iter()
            .map(|skill| {
                let text = format!("{} {}", skill.id, skill.description);

                cache
                    .entry(text)
                    .or_insert_with_key(|text| terms(&stemmer, text))
                    .clone()
            })
            .collect()
    };
    let query: HashSet<String> = terms(&stemmer, query).into_iter().collect();
    let scores = scores(&query, &documents);
    let mut ranked: Vec<(usize, f32)> = scores.into_iter().enumerate().collect();

    // A stable sort keeps catalog order among equal scores.
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let matched = ranked.iter().filter(|(_, score)| *score > 0.0).count();

    (
        ranked
            .into_iter()
            .map(|(index, _)| catalog[index].id.clone())
            .collect(),
        matched,
    )
}

/// Each document's BM25 score for the query's terms.
fn scores(query: &HashSet<String>, documents: &[Vec<String>]) -> Vec<f32> {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a catalog holds at most a few hundred skills"
    )]
    let count = documents.len() as f32;
    #[allow(
        clippy::cast_precision_loss,
        reason = "descriptions are a few hundred bytes"
    )]
    let average = documents.iter().map(Vec::len).sum::<usize>() as f32 / count.max(1.0);
    let mut containing: HashMap<&str, f32> = HashMap::new();

    for document in documents {
        for term in document.iter().collect::<HashSet<_>>() {
            *containing.entry(term.as_str()).or_default() += 1.0;
        }
    }

    documents
        .iter()
        .map(|document| {
            #[allow(
                clippy::cast_precision_loss,
                reason = "descriptions are a few hundred bytes"
            )]
            let length = document.len() as f32;

            query
                .iter()
                .filter_map(|term| {
                    let n = *containing.get(term.as_str())?;
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "a description repeats a word a few times"
                    )]
                    let frequency = document.iter().filter(|word| *word == term).count() as f32;
                    let idf = (1.0 + (count - n + 0.5) / (n + 0.5)).ln();

                    Some(
                        idf * frequency * (K1 + 1.0)
                            / (frequency + K1 * (1.0 - B + B * length / average)),
                    )
                })
                .sum()
        })
        .collect()
}

/// Lowercase alphanumeric words, stop words dropped, short forms spelled
/// out, each stemmed.
fn terms(stemmer: &Stemmer, text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty() && !STOP.contains(word))
        .flat_map(|word| {
            SHORT_FORMS
                .iter()
                .find(|(short, _)| *short == word)
                .map_or_else(|| vec![word], |(_, words)| words.to_vec())
        })
        .map(|word| stem(stemmer, word))
        .collect()
}

/// One root for a word's forms: "deployed", "deployment" and "deploys"
/// become "deploy"; "running", "runs" and "ran" become "run"; "migrate" and
/// "migration" become "migrat".
fn stem(stemmer: &Stemmer, word: &str) -> String {
    let word = IRREGULAR
        .iter()
        .find(|(form, _)| *form == word)
        .map_or(word, |(_, base)| base);

    stemmer.stem(word).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(id: &str, description: &str) -> CatalogEntry {
        CatalogEntry {
            id: id.into(),
            description: description.into(),
            bytes: 0,
        }
    }

    fn catalog() -> Vec<CatalogEntry> {
        vec![
            skill("vitest", "Write and run unit test suites"),
            skill(
                "slack-cli",
                "Read channels and threads and send replies in Slack",
            ),
            skill(
                "wrangler",
                "Run Wrangler CLI commands, including local development and deployment",
            ),
        ]
    }

    #[test]
    fn a_word_in_another_form_still_matches() {
        assert_eq!(
            order("the worker we deployed yesterday", &catalog())[0],
            "wrangler"
        );
        assert_eq!(
            order("tell the #releases channel it shipped", &catalog())[0],
            "slack-cli"
        );
        assert_eq!(order("add tests for the parser", &catalog())[0], "vitest");
    }

    #[test]
    fn skills_sharing_no_word_keep_catalog_order_after_the_matches() {
        assert_eq!(
            order("send a reply", &catalog()),
            ["slack-cli", "vitest", "wrangler"]
        );
        assert_eq!(order("", &catalog()), ["vitest", "slack-cli", "wrangler"]);
        assert_eq!(ranked("send a reply", &catalog()).1, 1);
        assert_eq!(ranked("", &catalog()).1, 0);
    }

    #[test]
    fn a_short_form_reads_as_the_words_it_stands_for() {
        let stemmer = Stemmer::create(Algorithm::English);
        let terms = |text: &str| terms(&stemmer, text);

        assert_eq!(
            terms("open a PR on gh"),
            terms("open a pull request on github")
        );
        assert_eq!(terms("update the docs"), terms("update the documentation"));

        let mut catalog = catalog();
        catalog.push(skill("github", "Review pull requests and issues"));
        assert_eq!(order("check my prs", &catalog)[0], "github");
    }

    #[test]
    fn a_words_forms_share_one_stem_and_short_words_stay_whole() {
        let stemmer = Stemmer::create(Algorithm::English);
        let stem = |word: &str| stem(&stemmer, word);
        let same = |a: &str, b: &str| assert_eq!(stem(a), stem(b), "{a} and {b}");

        same("deployed", "deployment");
        same("release", "releases");
        same("service", "services");
        same("configure", "configuration");
        same("running", "runs");
        same("library", "libraries");
        same("cached", "caching");
        same("retry", "retries");
        same("migrate", "migration");
        same("update", "updated");
        same("validate", "validation");
        same("delete", "deletion");
        same("session", "sessions");
        same("organize", "organization");
        same("configurable", "configure");
        same("disable", "disabled");
        same("state", "states");
        same("error", "errors");
        same("wrote", "writing");
        same("ran", "running");
        same("built", "building");
        assert_ne!(stem("general"), stem("generate"));
        // Porter2 joins these, as every Porter stemmer does; no skill in the
        // bench catalog tells them apart, so the tables leave them be.
        same("universe", "university");
        assert_eq!(stem("bus"), "bus");
        assert_eq!(stem("all"), "all");
    }

    /// The `bench/ask` requests, each with the one skill it needs.
    fn bench_requests() -> Vec<(&'static str, Vec<(String, String)>)> {
        let read = |file: &str| -> serde_json::Value {
            let path = format!("{}/../../bench/ask/{file}", env!("CARGO_MANIFEST_DIR"));

            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        let pairs = |file: &str| {
            read(file)
                .as_array()
                .unwrap()
                .iter()
                .map(|case| {
                    (
                        case["query"].as_str().unwrap().to_owned(),
                        case["want"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        };

        // An ask case's need, with the first skill it wants; cases wanting
        // only tools are left out.
        let cases = read("cases.json")
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|case| {
                let skill = case["want"]
                    .as_array()?
                    .iter()
                    .flat_map(|group| group.as_array().into_iter().flatten())
                    .find_map(|want| want.as_str()?.strip_prefix("skill:"))?;

                Some((case["need"].as_str()?.to_owned(), skill.to_owned()))
            })
            .collect();

        vec![
            ("ranking.json", pairs("ranking.json")),
            ("ranking-heldout.json", pairs("ranking-heldout.json")),
            ("cases.json", cases),
        ]
    }

    #[test]
    fn the_bench_requests_find_their_skill_in_the_top_three() {
        let skills = serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(format!(
                "{}/../../bench/ask/catalog.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap();
        let catalog: Vec<CatalogEntry> = skills["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                skill(
                    entry["id"].as_str().unwrap(),
                    entry["description"].as_str().unwrap(),
                )
            })
            .collect();

        // Snowball English with the irregular and short-form tables: 42 of 45,
        // 27 of 30 and 6 of 8 first; 43, 29 and 7 in the top three.
        for ((file, requests), (first, top3)) in
            bench_requests()
                .into_iter()
                .zip([(42, 43), (27, 29), (6, 7)])
        {
            let ranks: Vec<usize> = requests
                .iter()
                .map(|(query, want)| {
                    order(query, &catalog)
                        .iter()
                        .position(|id| id == want)
                        .unwrap()
                        + 1
                })
                .collect();

            assert!(
                ranks.iter().filter(|rank| **rank == 1).count() >= first,
                "{file}: {ranks:?}"
            );
            assert!(
                ranks.iter().filter(|rank| **rank <= 3).count() >= top3,
                "{file}: {ranks:?}"
            );
        }
    }
}

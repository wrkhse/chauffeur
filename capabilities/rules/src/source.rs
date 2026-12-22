//! Where rules come from: one folder of strict JSON files and JavaScript
//! modules (`skills/rules/` in this repo), and a project's `.chauffeur/rules/`,
//! read from the workspace and its ancestors up to the Git root.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use chauffeur_core::{read_files, read_own_files};

use crate::rule::Rule;

const MAX_RULES: usize = 64;
const MAX_FILE_BYTES: u64 = 16_384;
/// A rule is JSON, or a JavaScript module.
const RULE_FILES: &[&str] = &["json", "js"];
const JSON: &[&str] = &["json"];
/// Times one of your rules is tried: a busy machine can hold a sound script
/// past its deadline, and a skipped rule stays out until the next reload.
const OWN_ATTEMPTS: usize = 3;
const MAX_PROJECT_DEPTH: usize = 8;
const MAX_PROJECT_FILES: usize = 16;
const MAX_PROJECT_RULES: usize = 32;

/// Every rule in `directory`; a missing directory has none. IDs must be
/// unique.
pub fn load_dir(directory: &Path) -> Result<Vec<Rule>, String> {
    load_dirs(&[directory])
}

/// Every rule in `directories`, in order, such as the shipped rules and then
/// your own; a missing directory has none. IDs must be unique across all of
/// them, so one folder never silently replaces another's rule.
pub fn load_dirs(directories: &[&Path]) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();
    let limit = MAX_RULES.saturating_mul(directories.len());

    for directory in directories {
        collect(
            read_files(directory, RULE_FILES, MAX_RULES, MAX_FILE_BYTES)?,
            &mut rules,
            limit,
        )?;
    }

    Ok(rules)
}

/// A rule file left out, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: PathBuf,
    pub error: String,
}

/// Add your own rules in `directory` to `rules`; a missing directory has
/// none. Only you write this folder, so a file may be a link, such as into
/// your dotfiles. A file that cannot be used is returned, not an error, so one
/// bad rule never takes the others away.
///
/// # Errors
/// An unreadable folder, or one holding too many files.
pub fn load_own(directory: &Path, rules: &mut Vec<Rule>) -> Result<Vec<Skipped>, String> {
    let limit = rules.len().saturating_add(MAX_RULES);
    let mut skipped = Vec::new();

    for (path, bytes) in read_own_files(directory, RULE_FILES, MAX_RULES, MAX_FILE_BYTES)? {
        let added = bytes.and_then(|bytes| {
            let mut attempt = || collect(vec![(path.clone(), bytes.clone())], rules, limit);
            let mut result = attempt();

            for _ in 1..OWN_ATTEMPTS {
                if result.is_ok() {
                    break;
                }
                result = attempt();
            }
            result
        });

        if let Err(error) = added {
            skipped.push(Skipped { path, error });
        }
    }

    Ok(skipped)
}

/// Every project rule for `workspace`, from its Git root down to the
/// workspace, so a sibling repository never contributes. A relative
/// workspace or one outside a Git repository has none. IDs must be unique
/// across all levels.
pub fn load_project(workspace: &str) -> Result<Vec<Rule>, String> {
    let mut rules = Vec::new();

    for files in project_levels(workspace, "rules", RULE_FILES, MAX_FILE_BYTES)? {
        collect(files, &mut rules, MAX_PROJECT_RULES)?;
    }

    Ok(rules)
}

/// Every JSON file in `.chauffeur/<folder>/` from the workspace's Git root
/// down to the workspace, root first.
pub(crate) fn project_json(
    workspace: &str,
    folder: &str,
    max_bytes: u64,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    Ok(project_levels(workspace, folder, JSON, max_bytes)?
        .into_iter()
        .flatten()
        .collect())
}

/// One level's files, as `(path, bytes)`.
type Files = Vec<(PathBuf, Vec<u8>)>;

/// `.chauffeur/<folder>/` files for each level from the Git root down. A
/// relative workspace or one outside a Git repository has none.
fn project_levels(
    workspace: &str,
    folder: &str,
    extensions: &[&str],
    max_bytes: u64,
) -> Result<Vec<Files>, String> {
    let path = Path::new(workspace);

    if !path.is_absolute() {
        return Ok(Vec::new());
    }

    // A workspace that no longer exists, such as a removed worktree, has no
    // project files; that must not hide what is shipped.
    let path = match std::fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("resolve {workspace}: {error}")),
    };
    let ancestors: Vec<PathBuf> = path
        .ancestors()
        .take(MAX_PROJECT_DEPTH)
        .map(Path::to_path_buf)
        .collect();
    let Some(root) = ancestors
        .iter()
        .position(|directory| directory.join(".git").exists())
    else {
        return Ok(Vec::new());
    };

    ancestors
        .iter()
        .take(root.saturating_add(1))
        .rev()
        .map(|directory| project_files(directory, folder, extensions, max_bytes))
        .collect()
}

fn collect(
    files: Vec<(PathBuf, Vec<u8>)>,
    rules: &mut Vec<Rule>,
    limit: usize,
) -> Result<(), String> {
    let mut ids: HashSet<String> = rules.iter().map(|rule| rule.id.clone()).collect();

    for (file, bytes) in files {
        let rule = if file.extension().is_some_and(|extension| extension == "js") {
            let source = String::from_utf8(bytes).map_err(|error| error.to_string());
            let name = file
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());

            source.and_then(|source| js_rule(&name, source))
        } else {
            Rule::from_json(&bytes)
        }
        .map_err(|error| format!("{}: {error}", file.display()))?;

        if rules.len() == limit {
            return Err(format!("{}: more than {limit} rules", file.display()));
        }
        if !ids.insert(rule.id.clone()) {
            return Err(format!("{}: duplicate id {}", file.display(), rule.id));
        }

        rules.push(rule);
    }

    Ok(())
}

/// JavaScript rules already loaded, by file name and exact contents: project
/// rules are read on every signal, and loading runs the module's top-level
/// code, which may take up to its 50 ms deadline.
static JS_RULES: LazyLock<Mutex<HashMap<(String, String), Rule>>> = LazyLock::new(Mutex::default);
/// Cached rules kept at most; the cache empties when it would grow past.
const MAX_CACHED: usize = 256;

#[cfg(test)]
thread_local! {
    /// Loads on this thread that missed the cache, so a test can see a hit
    /// skipped the load; per thread, so tests running alongside don't count.
    static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The rule a JavaScript file holds, from the cache when it is unchanged. The
/// cache keeps the checked rule, not module state: each `admit` call runs
/// the module afresh.
fn js_rule(name: &str, source: String) -> Result<Rule, String> {
    let key = (name.to_string(), source);

    if let Some(rule) = JS_RULES
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).cloned())
    {
        return Ok(rule);
    }

    #[cfg(test)]
    LOADS.set(LOADS.get() + 1);
    let rule = Rule::from_js(name, &key.1)?;
    if let Ok(mut cache) = JS_RULES.lock() {
        if cache.len() >= MAX_CACHED {
            cache.clear();
        }
        cache.insert(key, rule.clone());
    }

    Ok(rule)
}

/// Files in `directory/.chauffeur/<folder>`. Symlinked directories are
/// rejected so a file cannot be read from outside the worktree;
/// [`read_files`] rejects symlinked files.
fn project_files(
    directory: &Path,
    folder: &str,
    extensions: &[&str],
    max_bytes: u64,
) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let config = directory.join(".chauffeur");
    let folder = config.join(folder);

    for item in [&config, &folder] {
        if item
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(format!("{} must not be a symlink", item.display()));
        }
    }

    read_files(&folder, extensions, MAX_PROJECT_FILES, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(text: &str) -> String {
        format!(
            r#"export default {{ schema_version: 2, id: "cached", name: "Cached", on: "turn_end", steps: [], then: {{ delivery: "resume", text: "{text}" }}, admit() {{ return true; }} }};"#
        )
    }

    #[test]
    fn an_unchanged_js_rule_is_loaded_once_and_a_changed_one_again() {
        let loads = || LOADS.get();
        let before = loads();
        let first = js_rule("cache-test.js", rule("one")).unwrap();
        assert_eq!(loads(), before + 1);
        let key = ("cache-test.js".to_string(), rule("one"));

        assert!(JS_RULES.lock().unwrap().contains_key(&key));
        assert_eq!(js_rule("cache-test.js", rule("one")).unwrap(), first);
        // The hit did not load the module again.
        assert_eq!(loads(), before + 1);

        let changed = js_rule("cache-test.js", rule("two")).unwrap();
        assert_ne!(changed, first);
        assert!(
            JS_RULES
                .lock()
                .unwrap()
                .contains_key(&("cache-test.js".to_string(), rule("two")))
        );

        // A broken file is never cached, and still fails.
        assert!(js_rule("cache-test.js", "export default 1;".into()).is_err());
        assert!(js_rule("cache-test.js", "export default 1;".into()).is_err());
    }
}

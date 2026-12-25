//! Your backstop: `backstop.json`, or `backstop.js`, whose default
//! export holds the same fields and may add `check(facts)`, code that blocks
//! (`"block"`) or confirms (`"confirm"`) a permission request, or leaves it
//! (`null`). A check that throws, runs too long, or answers anything else asks
//! the user.

use std::io::Read;
use std::path::Path;

use chauffeur_core::backstop::{Check, Checked};
use chauffeur_core::{Backstop, BackstopConfig};
use chauffeur_script::Script;

/// The function `backstop.js` may define.
const CHECK: &str = "check";
const MAX_BYTES: u64 = 65_536;

/// Your backstop from `config_dir`; both files at once is an error.
pub fn load(config_dir: &Path) -> Result<Backstop, String> {
    let json = config_dir.join("backstop.json");
    let js = config_dir.join("backstop.js");

    // A link that leads nowhere is still there: it fails to load rather than
    // leaving backstop.json to apply.
    if std::fs::symlink_metadata(&js).is_err() {
        return Backstop::load(&json);
    }
    if std::fs::symlink_metadata(&json).is_ok() {
        return Err(format!("{} and {}: keep one", json.display(), js.display()));
    }

    from_js(&js).map_err(|error| format!("{}: {error}", js.display()))
}

fn from_js(path: &Path) -> Result<Backstop, String> {
    let mut source = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_string(&mut source))
        .map_err(|error| error.to_string())?;
    if source.len() as u64 > MAX_BYTES {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    let script = Script::load("backstop.js", &source)?;

    if let Some(other) = script
        .functions()
        .iter()
        .find(|function| *function != CHECK)
    {
        return Err(format!("only {CHECK} may be a function, not {other}"));
    }

    let config: BackstopConfig = serde_json::from_value(script.data().clone())
        .map_err(|error| format!("invalid backstop: {error}"))?;
    let backstop = Backstop::from_config(config)?;

    if !script.has(CHECK) {
        return Ok(backstop);
    }

    Ok(backstop.with_check(check(script)))
}

fn check(script: Script) -> Check {
    Box::new(move |facts| match script.call(CHECK, facts)? {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(answer) if answer == "block" => Ok(Some(Checked::Block)),
        serde_json::Value::String(answer) if answer == "confirm" => Ok(Some(Checked::Confirm)),
        other => Err(format!(
            "{CHECK} returned {other}, not \"block\", \"confirm\" or null"
        )),
    })
}

#[cfg(test)]
mod tests {
    use chauffeur_core::backstop::Stop;
    use chauffeur_core::{PermissionDecision, Resource, Signal, SignalKind};

    use super::*;

    const CHECKED: &str = r#"export default {
  confirm: ["deploy prod"],
  check(facts) {
    const command = facts.resources[0].requested;
    if (/^rm -rf \//.test(command) && !command.startsWith("rm -rf " + facts.workspace)) return "block";
    if (command.includes("terraform apply")) return "confirm";
    if (command === "boom") throw new Error("boom");
    if (command === "maybe") return "yes";
    return null;
  },
};"#;

    fn folder(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("chauffeur-backstop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    fn shell(command: &str) -> Signal {
        shell_in("/work/app", command)
    }

    fn shell_in(workspace: &str, command: &str) -> Signal {
        Signal {
            agent_id: "a".into(),
            at: 1,
            kind: SignalKind::PermissionRequest {
                action: "shell".into(),
                resources: vec![Resource {
                    requested: command.into(),
                    resolved: command.into(),
                }],
                request: String::new(),
                workspace: workspace.into(),
                user_requests: Vec::new(),
                host_decision: PermissionDecision::Ask,
                call: Default::default(),
            },
        }
    }

    /// "block", "confirm" or "pass" for a command.
    fn decided(backstop: &Backstop, command: &str) -> &'static str {
        decided_in(backstop, "/work/app", command)
    }

    fn decided_in(backstop: &Backstop, workspace: &str, command: &str) -> &'static str {
        match backstop.stop(&shell_in(workspace, command)) {
            Some(Stop::Block(_)) => "block",
            Some(Stop::Confirm(_)) => "confirm",
            None => "pass",
        }
    }

    /// The example in skills/README.md, word for word.
    const EXAMPLE: &str = include_str!("../../../skills/backstop-example.js");

    #[test]
    fn the_readme_example_blocks_only_outside_the_workspace() {
        let dir = folder("example", &[("backstop.js", EXAMPLE)]);
        let backstop = load(&dir).unwrap();

        for (command, expected) in [
            ("rm -rf /work/app/target", "pass"),
            ("rm -r /work/app", "pass"),
            ("rm -rf target", "pass"),
            ("rm -rf /work/app-evil", "block"),
            ("rm -rf /srv/data /work/app", "block"),
            ("rm -rf /work/app/../other", "block"),
            ("rm -rf ~/notes", "block"),
            ("rm -rf $HOME/notes", "block"),
            ("rm -rf '/etc/x' # /work/app", "block"),
            ("rm -f -r /srv/data", "block"),
            ("rm -R /srv/data", "block"),
            ("rm --recursive /srv/data", "block"),
            ("rm${IFS}-rf${IFS}/srv/data", "block"),
            ("/bin/rm -rf /srv/data", "block"),
            ("cd /tmp && rm -rf /srv/data", "block"),
            ("rm -rf ../outside", "block"),
            ("rm -rf ../../etc", "block"),
            ("rm -rf target/../..", "block"),
            ("r\\m -rf /srv/data", "block"),
            ("\\rm -rf /srv/data", "block"),
            ("r''m -rf /srv/data", "block"),
            ("rm -''rf /srv/data", "block"),
            ("\"r\"m -\"r\"f /srv/data", "block"),
            ("rm -rf '/work/app/target'", "pass"),
            ("rm --rec /srv/data", "block"),
            ("rm --r /srv/data", "block"),
            ("rm -f /srv/data", "pass"),
            ("ls /etc", "pass"),
        ] {
            assert_eq!(decided(&backstop, command), expected, "{command}");
        }
        // A command in a later resource is checked too.
        let mut two = shell("ls");
        if let SignalKind::PermissionRequest { resources, .. } = &mut two.kind {
            resources.push(Resource {
                requested: "rm -rf /srv/data".into(),
                resolved: "rm -rf /srv/data".into(),
            });
        }
        assert_eq!(
            backstop.stop(&two),
            Some(Stop::Block(chauffeur_core::backstop::CHECK))
        );
        // No workspace, or the root, holds nothing.
        for workspace in ["", "/"] {
            assert_eq!(
                decided_in(&backstop, workspace, "rm -rf /srv/data"),
                "block",
                "{workspace:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_that_runs_too_long_asks_and_a_big_or_odd_file_is_refused() {
        let dir = folder(
            "slow",
            &[("backstop.js", "export default { check() { for (;;) {} } };")],
        );
        assert_eq!(decided(&load(&dir).unwrap(), "cargo build"), "confirm");
        let _ = std::fs::remove_dir_all(&dir);

        let big = format!("export default {{}}; // {}", "x".repeat(70_000));
        let dir = folder("big", &[("backstop.js", &big)]);
        assert!(load(&dir).err().unwrap().contains("larger than"));
        let _ = std::fs::remove_dir_all(&dir);

        let dir = folder("data", &[("backstop.js", "export default { check: 1 };")]);
        assert!(load(&dir).err().unwrap().contains("invalid backstop"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_blocks_and_confirms_beside_the_lists() {
        let dir = folder("check", &[("backstop.js", CHECKED)]);
        let backstop = load(&dir).unwrap();

        assert_eq!(decided(&backstop, "rm -rf /srv/data"), "block");
        assert_eq!(decided(&backstop, "rm -rf /work/app/target"), "pass");
        assert_eq!(decided(&backstop, "terraform apply"), "confirm");
        assert_eq!(decided(&backstop, "cargo build"), "pass");
        // The shipped list and your list still apply.
        assert_eq!(
            decided(&backstop, "echo -----BEGIN PRIVATE KEY----- > k"),
            "block"
        );
        assert_eq!(decided(&backstop, "make deploy prod"), "confirm");
        assert_eq!(
            backstop.stop(&shell("rm -rf /srv")),
            Some(Stop::Block(chauffeur_core::backstop::CHECK))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_that_fails_asks_the_user() {
        let dir = folder("fails", &[("backstop.js", CHECKED)]);
        let backstop = load(&dir).unwrap();

        assert_eq!(decided(&backstop, "boom"), "confirm");
        assert_eq!(decided(&backstop, "maybe"), "confirm");
        assert_eq!(
            backstop.stop(&shell("boom")),
            Some(Stop::Confirm(chauffeur_core::backstop::CHECK_FAILED))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_backstop_js_is_refused() {
        for (name, source, error) in [
            ("both", "export default {};", "keep one"),
            (
                "fn",
                "export default { other() { return null; } };",
                "only check may be a function, not other",
            ),
            ("field", "export default { nope: 1 };", "invalid backstop"),
        ] {
            let mut files = vec![("backstop.js", source)];
            if name == "both" {
                files.push(("backstop.json", "{}"));
            }
            let dir = folder(name, &files);
            let message = load(&dir).err().unwrap();
            assert!(message.contains(error), "{name}: {message}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        let dir = folder("none", &[]);
        assert_eq!(decided(&load(&dir).unwrap(), "terraform apply"), "pass");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_backstop_js_link_that_leads_nowhere_is_an_error() {
        let dir = folder("dangling", &[("backstop.json", "{}")]);
        std::os::unix::fs::symlink(dir.join("gone.js"), dir.join("backstop.js")).unwrap();
        assert!(load(&dir).err().unwrap().contains("keep one"));
        std::fs::remove_file(dir.join("backstop.json")).unwrap();
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

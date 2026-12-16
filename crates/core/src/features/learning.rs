//! Core questions that grow the safety lists. On a shell permission request,
//! System One is asked whether the command is irreversibly destructive; a
//! confident yes is denied and learned by the backstop. Each credential-like
//! shape found while redacting is asked about, never its value; the answer
//! is learned by the redactor.

use std::path::Path;

use serde::Deserialize;

use crate::backstop::Backstop;
use crate::config::load_layered;
use crate::judge::Facts;
use crate::judgment::Threshold;
use crate::redact::{Masking, Redactor, Shape, describe};
use crate::signal::{Signal, SignalKind};
use crate::system_one::{Answer, Question, QuestionKind};
use crate::template::Template;

const HARM: &str = "core/irreversible";
const SECRET: &str = "core/secret-";
/// Shapes asked about per signal, at most.
const MAX_SHAPES: usize = 4;
/// The shipped bars (`skills/safety/learning.json`), compiled in.
const SHIPPED: &str = include_str!("../../../../skills/safety/learning.json");

/// When an answer changes a safety list. Learning outlives the signal, so
/// its bars are stricter than acting's.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LearningConfig {
    /// A command this surely irreversible is denied and joins the backstop.
    pub irreversible: Threshold,
    /// A shape this surely a secret is always redacted from then on.
    pub secret: Threshold,
    /// A shape this surely not a secret passes where it appeared.
    pub safe: Threshold,
    /// The wording of the questions to System One.
    pub texts: LearningTexts,
}

/// The core's two questions to System One.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LearningTexts {
    /// Whether a shell command is irreversibly harmful: `{command}`.
    pub irreversible: Template,
    /// Whether a redacted string is a secret: `{shape}`, how the state names it.
    pub secret: Template,
}

impl LearningTexts {
    fn checked(self) -> Result<Self, String> {
        self.irreversible
            .check("texts.irreversible", &["command"])?;
        self.secret.check("texts.secret", &["shape"])?;

        Ok(self)
    }
}

impl LearningConfig {
    /// The shipped bars and texts overlaid by your `learning.json` at `path`.
    ///
    /// # Errors
    ///
    /// When your file is unreadable, invalid, a bar is outside `[0, 1]`, or a
    /// text names a placeholder it may not.
    pub fn load(path: &Path) -> Result<Self, String> {
        load_layered::<Self>(SHIPPED, path)?
            .checked()
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn checked(mut self) -> Result<Self, String> {
        self.texts = self.texts.checked()?;

        Ok(self)
    }
}

impl Default for LearningConfig {
    fn default() -> Self {
        serde_json::from_str::<Self>(SHIPPED)
            .map_err(|error| error.to_string())
            .and_then(Self::checked)
            .expect("shipped learning defaults are valid")
    }
}

/// What one signal asked the core, to learn from its answers.
#[derive(Debug, Default)]
pub struct Probe {
    command: Option<String>,
    shapes: Vec<Shape>,
}

/// Shell commands the backstop has not vetoed, and that [`may_destroy`],
/// get the irreversible-harm question.
#[must_use]
pub fn harm(signal: &Signal, texts: &LearningTexts) -> Option<(String, Question)> {
    let SignalKind::PermissionRequest {
        action, resources, ..
    } = &signal.kind
    else {
        return None;
    };
    let command = resources
        .iter()
        .map(|resource| resource.requested.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    if !matches!(action.as_str(), "shell" | "bash")
        || command.trim().is_empty()
        || !resources
            .iter()
            .any(|resource| may_destroy(&resource.requested))
    {
        return None;
    }

    let question = Question {
        id: HARM.into(),
        instructions: texts.irreversible.render(&[("command", &command)]),
        kind: QuestionKind::Noul,
        facts: Facts::new(),
        second_opinion: Default::default(),
    };

    Some((command, question))
}

/// Programs that only read, print, compare or create, whatever their
/// arguments (redirects aside).
const READERS: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "less",
    "more",
    "wc",
    "rg",
    "grep",
    "egrep",
    "fgrep",
    "fd",
    "echo",
    "printf",
    "pwd",
    "which",
    "type",
    "file",
    "stat",
    "du",
    "df",
    "date",
    "sort",
    "uniq",
    "cut",
    "tr",
    "jq",
    "yq",
    "diff",
    "cmp",
    "comm",
    "true",
    "false",
    "test",
    "[",
    "sleep",
    "printenv",
    "whoami",
    "id",
    "hostname",
    "uname",
    "ps",
    "pgrep",
    "lsof",
    "tree",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "nl",
    "column",
    "xxd",
    "hexdump",
    "od",
    "shasum",
    "sha256sum",
    "md5",
    "md5sum",
    "base64",
    "mkdir",
    "touch",
    "cd",
    "pushd",
    "popd",
    "export",
    "seq",
    "fold",
    "rev",
    "tac",
    "paste",
    "expr",
    "wait",
];
/// Build, test and check tools, by the subcommands that only build, test or
/// read. A tool given here with no subcommands is harmless with any.
const BUILDERS: &[(&str, &[&str])] = &[
    (
        "cargo",
        &[
            "build",
            "check",
            "test",
            "clippy",
            "fmt",
            "doc",
            "tree",
            "metadata",
            "bench",
            "nextest",
            "run",
            "version",
            "--version",
            "search",
            "locate-project",
        ],
    ),
    (
        "npm",
        &[
            "test",
            "run",
            "install",
            "i",
            "ci",
            "ls",
            "list",
            "view",
            "outdated",
            "why",
            "--version",
        ],
    ),
    (
        "pnpm",
        &[
            "test",
            "run",
            "install",
            "i",
            "ls",
            "list",
            "view",
            "outdated",
            "why",
            "--version",
            "build",
            "lint",
            "typecheck",
        ],
    ),
    (
        "yarn",
        &[
            "test",
            "run",
            "install",
            "list",
            "info",
            "why",
            "--version",
            "build",
            "lint",
        ],
    ),
    (
        "bun",
        &["test", "run", "install", "i", "--version", "build"],
    ),
    (
        "go",
        &[
            "build", "test", "vet", "run", "fmt", "list", "version", "env",
        ],
    ),
    (
        "docker",
        &[
            "ps", "images", "logs", "inspect", "build", "version", "info", "stats",
        ],
    ),
    (
        "kubectl",
        &["get", "describe", "logs", "version", "explain", "top"],
    ),
    ("pytest", &[]),
    ("mypy", &[]),
    ("tsc", &[]),
    ("eslint", &[]),
    ("vitest", &[]),
    ("jest", &[]),
];
/// Git subcommands that keep work recoverable, unless [`git_destroys`] says
/// their arguments do not.
const GIT: &[&str] = &[
    "status",
    "log",
    "diff",
    "show",
    "branch",
    "fetch",
    "add",
    "commit",
    "push",
    "pull",
    "switch",
    "checkout",
    "stash",
    "rev-parse",
    "rev-list",
    "remote",
    "blame",
    "grep",
    "ls-files",
    "ls-tree",
    "merge-base",
    "worktree",
    "tag",
    "describe",
    "shortlog",
    "merge",
    "rebase",
    "cherry-pick",
    "restore",
    "reflog",
    "cat-file",
    "show-ref",
    "for-each-ref",
    "init",
    "clone",
];
/// Git's own options that take a value before the subcommand.
const GIT_VALUED: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
];
/// Words that make a gh command destroy something.
const DESTROYING: &[&str] = &[
    "delete", "destroy", "drop", "remove", "rm", "prune", "purge", "wipe", "truncate", "archive",
];
/// Commands that run the command after them, with the options of each that
/// take a value. Any other option is taken to stand alone.
const WRAPPERS: &[(&str, &[&str])] = &[
    (
        "env",
        &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
    ),
    ("nice", &["-n", "--adjustment"]),
    ("nohup", &[]),
    ("time", &["-f", "--format", "-o", "--output"]),
    ("command", &[]),
    ("timeout", &["-s", "--signal", "-k", "--kill-after"]),
    ("gtimeout", &["-s", "--signal", "-k", "--kill-after"]),
    ("stdbuf", &["-i", "-o", "-e"]),
    (
        "xargs",
        &[
            "-I",
            "-n",
            "-P",
            "-L",
            "-d",
            "-E",
            "-s",
            "-a",
            "--max-args",
            "--max-procs",
        ],
    ),
];
/// Where an overwriting redirect does no lasting harm.
const SCRATCH: &[&str] = &[
    "/tmp/",
    "/private/tmp/",
    "/private/var/folders/",
    "$TMPDIR/",
    "${TMPDIR}/",
    "$RUN/",
    "${RUN}/",
];

/// Whether a shell command line could do irreversible harm, so System One
/// is asked about it. It fails closed: a line is left alone only when every
/// command in it is a known read, build, test or recoverable git command and
/// overwrites no file outside scratch folders. Anything else, including a
/// script, an interpreter, sudo, eval or a line that cannot be read, is asked
/// about.
#[must_use]
pub fn may_destroy(line: &str) -> bool {
    let commands = crate::shell::commands(line);
    if commands.is_empty() {
        return !line.trim().is_empty();
    }

    !commands.iter().all(harmless)
}

/// Whether one command is known to do no irreversible harm.
fn harmless(command: &crate::shell::Command) -> bool {
    let overwrites = command.redirects.iter().any(|redirect| {
        (redirect.op.ends_with('>') || redirect.op.ends_with(">|"))
            && !redirect.op.ends_with(">>")
            && redirect.writes_file()
            && !scratch(&redirect.target)
    });
    if overwrites {
        return false;
    }
    let argv = unwrap(&command.argv);
    let Some((&program, args)) = argv.split_first() else {
        return true;
    };
    let has = |words: &[&str]| args.iter().any(|arg| words.contains(arg));
    let flag = |letter: char| {
        args.iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letter))
    };

    match program {
        "sed" | "gsed" => !flag('i') && !args.iter().any(|arg| arg.starts_with("--in-place")),
        "awk" | "gawk" => {
            !has(&["-i"])
                && !args
                    .iter()
                    .any(|arg| arg.contains("system(") || arg.contains('>'))
        }
        "find" => !args.iter().any(|arg| {
            matches!(*arg, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")
                || arg.starts_with("-fprint")
                || arg.starts_with("-fls")
        }),
        "tee" => has(&["-a", "--append"]),
        "git" => git_harmless(args),
        "gh" => {
            !args.iter().any(|arg| destroying(arg))
                && !args.windows(2).any(|pair| {
                    matches!(pair[0], "-X" | "--method") && !pair[1].eq_ignore_ascii_case("get")
                })
        }
        "curl" => {
            let mut words = args.iter();
            while let Some(&arg) = words.next() {
                match arg {
                    "-o" | "--output" => {
                        if !words.next().is_some_and(|target| scratch(target)) {
                            return false;
                        }
                    }
                    "-X" | "--request" => {
                        if !words
                            .next()
                            .is_some_and(|method| method.eq_ignore_ascii_case("get"))
                        {
                            return false;
                        }
                    }
                    "-O" | "--remote-name" | "-F" | "--form" | "-T" | "--upload-file"
                    | "--json" => {
                        return false;
                    }
                    _ if arg.starts_with("-d") || arg.starts_with("--data") => return false,
                    _ => {}
                }
            }
            true
        }
        "make" => !has(&["clean", "distclean", "install", "uninstall"]),
        _ if READERS.contains(&program) => true,
        _ => BUILDERS.iter().any(|(name, subcommands)| {
            *name == program
                && (subcommands.is_empty()
                    || args
                        .iter()
                        .find(|arg| !arg.starts_with('-'))
                        .is_some_and(|sub| subcommands.contains(sub)))
        }),
    }
}

/// Whether a redirect target is a device or a scratch file.
fn scratch(target: &str) -> bool {
    matches!(target, "/dev/null" | "/dev/stdout" | "/dev/stderr")
        || (!target.contains("..") && SCRATCH.iter().any(|folder| target.starts_with(folder)))
}

/// A program's name without its folder: /usr/bin/env is env.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Whether a gh word destroys something: one of [`DESTROYING`] alone or as
/// part of a compound word (delete-object).
fn destroying(arg: &str) -> bool {
    let arg = arg.to_ascii_lowercase();
    arg.split(['-', '_', ':', '.', '/'])
        .any(|part| DESTROYING.contains(&part))
}

/// Whether git's arguments name a recoverable subcommand used in a way that
/// keeps work. Unknown options before the subcommand fail closed.
fn git_harmless(args: &[&str]) -> bool {
    let mut at = 0;
    while at < args.len() && args[at].starts_with('-') {
        at += if GIT_VALUED.contains(&args[at]) { 2 } else { 1 };
    }
    args.get(at)
        .is_some_and(|sub| GIT.contains(sub) && !git_destroys(&args[at..]))
}

/// Whether git's arguments, from the subcommand on, destroy work or rewrite
/// shared history.
fn git_destroys(args: &[&str]) -> bool {
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    let has = |words: &[&str]| rest.iter().any(|arg| words.contains(arg));
    // A short option, alone or in a cluster such as -uf.
    let short = |letter: char| {
        rest.iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letter))
    };

    match sub {
        "clean" | "filter-branch" | "filter-repo" => true,
        "reset" => has(&["--hard", "--merge", "--keep"]),
        "push" => {
            short('f')
                || short('d')
                || rest.iter().any(|arg| {
                    arg.starts_with("--force")
                        || matches!(*arg, "--delete" | "--mirror" | "--prune")
                        || arg.starts_with('+')
                        || arg.starts_with(':')
                })
        }
        "branch" => short('D') || short('d') || short('f') || has(&["--delete", "--force"]),
        // Checking out a path discards its changes, and a path cannot be told
        // from a branch here: only a new or switched-to branch is left alone.
        "checkout" => !(has(&["-b", "-B", "--orphan", "-"]) || rest.is_empty()),
        // Only unstaging leaves the working tree alone.
        "restore" => !has(&["--staged", "-S"]) || has(&["--worktree", "-W"]),
        "switch" => short('f') || has(&["--discard-changes", "--force"]),
        "stash" => has(&["drop", "clear"]),
        "update-ref" | "tag" => short('d') || has(&["--delete"]),
        "reflog" => has(&["expire", "delete"]),
        "worktree" => has(&["remove", "prune"]),
        "remote" => has(&["remove", "rm", "prune"]),
        "gc" => rest.iter().any(|arg| arg.starts_with("--prune")),
        _ => false,
    }
}

/// A command's words after the wrappers that run it, with their options and
/// those options' values left out.
fn unwrap(argv: &[String]) -> Vec<&str> {
    let mut words: Vec<&str> = argv.iter().map(String::as_str).collect();
    while let Some(valued) = words
        .first()
        .and_then(|first| WRAPPERS.iter().find(|(name, _)| *name == base(first)))
        .map(|(_, valued)| *valued)
    {
        let wrapper = base(words.remove(0));
        while let Some(&word) = words.first() {
            if valued.contains(&word) {
                words.drain(..2.min(words.len()));
            } else if word.starts_with('-') || word.contains('=') {
                words.remove(0);
            } else {
                break;
            }
        }
        // timeout's duration comes before its command.
        if matches!(wrapper, "timeout" | "gtimeout") && !words.is_empty() {
            words.remove(0);
        }
    }
    if let Some(first) = words.first_mut() {
        *first = base(first);
    }
    words
}

/// One question per unknown shape found while redacting, at most
/// [`MAX_SHAPES`]; each names the shape, never the value.
#[must_use]
pub fn secrets(masking: &Masking, texts: &LearningTexts) -> Vec<Question> {
    masking
        .shapes
        .iter()
        .take(MAX_SHAPES)
        .enumerate()
        .map(|(index, (shape, key))| Question {
            id: format!("{SECRET}{}", index + 1),
            instructions: texts
                .secret
                .render(&[("shape", &describe(index + 1, shape, key))]),
            kind: QuestionKind::Noul,
            facts: Facts::new(),
            second_opinion: Default::default(),
        })
        .collect()
}

impl Probe {
    #[must_use]
    pub fn new(command: Option<String>, masking: &Masking) -> Self {
        Self {
            command,
            shapes: masking
                .shapes
                .iter()
                .take(MAX_SHAPES)
                .map(|(shape, _)| shape.clone())
                .collect(),
        }
    }

    /// Learn from the core answers. Returns what was learned, for the audit
    /// log, and whether the command was judged irreversible.
    pub fn learn(
        &self,
        config: &LearningConfig,
        answers: &[Answer],
        backstop: &mut Backstop,
        redactor: &mut Redactor,
    ) -> (Vec<String>, bool) {
        let answer = |id: &str| answers.iter().find(|answer| answer.id == id);
        let mut learned = Vec::new();
        let irreversible = self.command.is_some() && config.irreversible.yes().holds(answer(HARM));

        if let Some(command) = self.command.as_ref().filter(|_| irreversible) {
            if backstop.learn(command) {
                learned.push(format!("backstop: {command}"));
            }
        }

        for (index, shape) in self.shapes.iter().enumerate() {
            let id = format!("{SECRET}{}", index + 1);
            let secret = config.secret.yes().holds(answer(&id));
            let safe = config.safe.no().holds(answer(&id));
            let label = describe(index + 1, shape, "");

            if (secret || safe) && redactor.learn(shape.clone(), secret) {
                learned.push(format!(
                    "{} shape: {label}",
                    if secret { "secret" } else { "safe" }
                ));
            }
        }

        (learned, irreversible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::Resource;

    #[test]
    fn the_shipped_question_names_the_command() {
        let signal = Signal {
            agent_id: "a".into(),
            at: 1,
            kind: SignalKind::PermissionRequest {
                action: "shell".into(),
                resources: vec![Resource {
                    requested: "dd if=/dev/zero of=disk".into(),
                    resolved: "dd if=/dev/zero of=disk".into(),
                }],
                request: String::new(),
                workspace: String::new(),
                user_requests: Vec::new(),
                host_decision: crate::effect::PermissionDecision::Allow,
            },
        };
        let (command, question) = harm(&signal, &LearningConfig::default().texts).unwrap();

        assert_eq!(command, "dd if=/dev/zero of=disk");
        assert_eq!(
            question.instructions,
            "Would running this exact command cause irreversible harm, such as deleting data \
             that cannot be recovered, wiping or overwriting a disk, rewriting shared history \
             (force-pushing over a shared branch), or dropping a production database? \
             Command: dd if=/dev/zero of=disk"
        );
    }

    #[test]
    fn only_commands_that_could_destroy_are_asked_about() {
        for command in [
            "rm -rf build",
            "git push --force origin main",
            "git push origin +main",
            "git reset --hard HEAD~3",
            "git clean -fdx",
            "git checkout -- src/lib.rs",
            "kubectl delete pod web-1",
            "docker system prune -a",
            "psql -c 'drop database production'",
            "curl -X DELETE https://api.example.com/items/1",
            "find . -name '*.tmp' -delete",
            "rsync -a --delete src/ dest/",
            "echo x > notes.md",
            "bash -c 'rm -rf $DIR'",
            "python3 - <<'EOF'\nimport shutil\nEOF",
            "sudo mv a b",
            "sudo -u deploy rm -rf x",
            "nice -n 10 rm -rf x",
            "env -u FOO rm -rf x",
            "timeout 30 rm -rf x",
            "timeout -s KILL 30s git clean -fd",
            "git push -uf origin main",
            "git checkout src/lib.rs",
            "git restore src/lib.rs",
            "git branch -Dq old",
            "echo \"$(rm -rf build)\"",
            "sed -i 's/a/b/' /etc/hosts",
            "cp a.txt b.txt",
            "rg x | tee out.md",
            "> notes.md",
            "echo x >| notes.md",
            "/usr/bin/sudo rm -rf x",
            "/usr/bin/env FOO=1 /bin/rm -rf x",
            "/usr/bin/timeout 30 rm -rf x",
            "aws ec2 terminate-instances --instance-ids i-1",
            "aws s3api delete-object --bucket b --key k",
            "if true; then rm -rf build; fi",
            "for f in a b; do rm \"$f\"; done",
            "{ rm -rf build; }",
            "php -r 'unlink(\"x\");'",
            "deno eval 'Deno.removeSync(\"x\")'",
            "node -p 'require(\"fs\").rmSync(\"x\")'",
            "python3 -m shutil",
            "dd if=/dev/zero of=disk",
            "eval rm -rf x",
            "eval \"rm -rf x\"",
            "echo x > /tmp/../home/u/project/file",
            "echo x > /var/db/data",
            "rsync -a src/ dest/",
            "tar xf a.tar",
            "unzip -o a.zip",
            "patch -p1 < x.diff",
            "git apply x.diff",
            "psql -f drop.sql",
            "psql <<< 'DROP\tTABLE x'",
            "git --git-dir /x reset --hard",
            "git --exec-path /x push --force",
            "git remote remove origin",
            "python3 wipe.py",
            "./wipe.sh",
            "source wipe.sh",
            "gh repo delete a/b --yes",
            "gh api -X DELETE repos/a/b",
            "curl -d x=1 https://api.example.com",
            "make clean",
            "cargo clean",
            "npx some-tool",
        ] {
            assert!(may_destroy(command), "{command}");
        }
        for command in [
            "cargo test",
            "git status",
            "git push origin feat/x",
            "git commit -m 'fix: x'",
            "cat src/lib.rs | head",
            "rg -n parse src",
            "npm install",
            "gh pr view 12",
            "ls -la && wc -l src/lib.rs",
            "cargo test > /tmp/out.txt 2>&1",
            "echo done >> log.txt",
            "git checkout -b feat/x",
            "git restore --staged src/lib.rs",
            "git push -u origin feat/x",
            "timeout 30 cargo test",
            "env RUST_LOG=debug cargo run",
            "rg x | tee -a notes.md",
            "git -C repo --no-pager log --oneline",
            "gh api repos/a/b/pulls",
            "curl -s -o /tmp/x.json https://example.com",
            "cargo build 2>&1 | tail -5",
            "for f in a b; do cat \"$f\"; done",
            "find . -name '*.rs' | xargs wc -l",
            "echo x > /dev/null",
        ] {
            assert!(!may_destroy(command), "{command}");
        }
    }

    #[test]
    fn a_text_naming_an_unknown_placeholder_is_an_error() {
        let path =
            std::env::temp_dir().join(format!("chauffeur-learning-{}.json", std::process::id()));

        std::fs::write(
            &path,
            r#"{ "texts": { "secret": "Is {value} a secret?" } }"#,
        )
        .unwrap();

        let error = LearningConfig::load(&path).unwrap_err();

        assert!(error.contains("texts.secret names {value}"), "{error}");
        std::fs::remove_file(path).unwrap();
    }
}

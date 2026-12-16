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

/// Programs that delete, overwrite or rewrite whatever they are given.
const DESTRUCTIVE: &[&str] = &[
    "rm",
    "rmdir",
    "unlink",
    "shred",
    "srm",
    "dd",
    "truncate",
    "wipefs",
    "fdisk",
    "diskutil",
    "mv",
    "cp",
    "crontab",
    "launchctl",
    "chmod",
    "chown",
];
/// Programs that manage services, data or packages, destructive only with
/// one of [`DESTROYING`] among their words.
const SERVICES: &[&str] = &[
    "kubectl",
    "helm",
    "terraform",
    "pulumi",
    "aws",
    "gcloud",
    "az",
    "doctl",
    "fly",
    "flyctl",
    "heroku",
    "vercel",
    "netlify",
    "supabase",
    "firebase",
    "wrangler",
    "cf",
    "docker",
    "podman",
    "gh",
    "npm",
    "pnpm",
    "yarn",
    "brew",
    "psql",
    "mysql",
    "sqlite3",
    "mongosh",
    "redis-cli",
    "curl",
    "http",
    "xh",
];
/// Words that make a service command destroy something.
const DESTROYING: &[&str] = &[
    "delete",
    "destroy",
    "drop",
    "remove",
    "rm",
    "rmi",
    "prune",
    "purge",
    "uninstall",
    "unpublish",
    "terminate",
    "wipe",
    "truncate",
    "down",
    "flushall",
    "flushdb",
    "-xdelete",
    "--request=delete",
];
/// Interpreters whose inline code cannot be read here.
const INTERPRETERS: &[&str] = &[
    "bash",
    "sh",
    "zsh",
    "fish",
    "python",
    "python3",
    "node",
    "bun",
    "deno",
    "ruby",
    "perl",
    "php",
    "osascript",
    "eval",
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
    ("exec", &["-a"]),
    ("timeout", &["-s", "--signal", "-k", "--kill-after"]),
    ("gtimeout", &["-s", "--signal", "-k", "--kill-after"]),
    ("stdbuf", &["-i", "-o", "-e"]),
    ("ionice", &["-c", "-n", "-p"]),
    ("caffeinate", &["-t", "-w"]),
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
/// Wrappers that run a command as someone else: always asked about.
const ELEVATORS: &[&str] = &["sudo", "doas", "su", "pkexec", "runuser"];

/// Whether a shell command line could do irreversible harm, so System One
/// is asked about it: a program that deletes or overwrites, a service or
/// database command with a destroying word, a destructive git subcommand, a
/// find or rsync that deletes, an overwriting redirect outside scratch
/// folders, inline code in an interpreter, or a line that cannot be read.
/// Reads, builds, tests and the like are not asked about.
#[must_use]
pub fn may_destroy(line: &str) -> bool {
    let commands = crate::shell::commands(line);
    if commands.is_empty() {
        return !line.trim().is_empty();
    }
    let upper = line.to_ascii_uppercase();
    if ["DROP ", "TRUNCATE ", "DELETE FROM"]
        .iter()
        .any(|word| upper.contains(word))
    {
        return true;
    }

    commands.iter().any(|command| {
        let overwrites = command.redirects.iter().any(|redirect| {
            (redirect.op.ends_with('>') || redirect.op.ends_with(">|"))
                && !redirect.op.ends_with(">>")
                && redirect.writes_file()
                && !["/tmp/", "/private/", "/var/", "$RUN", "${RUN", "$TMPDIR"]
                    .iter()
                    .any(|scratch| redirect.target.starts_with(scratch))
        });
        if overwrites {
            return true;
        }
        if command
            .argv
            .first()
            .is_some_and(|first| ELEVATORS.contains(&base(first)))
        {
            return true;
        }
        let argv = unwrap(&command.argv);
        // A wrapper's option this does not know could leave its value as the
        // program: any destructive program among the words is asked about.
        if argv.len() < command.argv.len()
            && command
                .argv
                .iter()
                .any(|word| DESTRUCTIVE.contains(&base(word)) || base(word) == "git")
        {
            return true;
        }
        let Some((&program, args)) = argv.split_first() else {
            return false;
        };
        let has = |word: &str| args.contains(&word);

        DESTRUCTIVE.contains(&program)
            || program.starts_with("mkfs")
            || (matches!(program, "sed" | "gsed" | "perl")
                && args.iter().any(|arg| {
                    arg.starts_with("--in-place")
                        || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains('i'))
                }))
            || (program == "tee" && !args.iter().any(|arg| matches!(*arg, "-a" | "--append")))
            || (SERVICES.contains(&program) && args.iter().any(|arg| destroying(arg)))
            || (program == "find"
                && (has("-delete")
                    || args.windows(2).any(|pair| {
                        matches!(pair[0], "-exec" | "-execdir") && base(pair[1]) == "rm"
                    })))
            || (program == "rsync" && args.iter().any(|arg| arg.starts_with("--delete")))
            || (program == "git" && git_destroys(args))
            || (INTERPRETERS.contains(&program)
                && (command.heredoc
                    || args.first() == Some(&"eval")
                    || args.iter().any(|arg| {
                        matches!(
                            *arg,
                            "-c" | "-e" | "--eval" | "-" | "-r" | "-p" | "--print" | "-m"
                        )
                    })))
    })
}

/// A program's name without its folder: /usr/bin/sudo is sudo.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Whether a service command's word destroys something: one of
/// [`DESTROYING`] alone or as part of a compound subcommand
/// (terminate-instances, delete-object), or a DELETE request.
fn destroying(arg: &str) -> bool {
    let arg = arg.to_ascii_lowercase();
    arg == "-x"
        || arg == "--request"
        || DESTROYING.contains(&arg.as_str())
        || arg
            .split(['-', '_', ':', '.', '/'])
            .any(|part| DESTROYING.contains(&part))
}

/// Whether git's arguments destroy work or rewrite shared history.
fn git_destroys(args: &[&str]) -> bool {
    let mut at = 0;
    while at < args.len() && args[at].starts_with('-') {
        at += if matches!(args[at], "-C" | "-c") {
            2
        } else {
            1
        };
    }
    let Some((&sub, rest)) = args.get(at..).and_then(<[&str]>::split_first) else {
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
            "python3 scripts/generate.py",
            "git checkout -b feat/x",
            "git restore --staged src/lib.rs",
            "git push -u origin feat/x",
            "timeout 30 cargo test",
            "env RUST_LOG=debug cargo run",
            "rg x | tee -a notes.md",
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

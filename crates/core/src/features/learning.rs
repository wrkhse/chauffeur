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
/// read. A tool given here with no subcommands is harmless with any. Running
/// a program or script (cargo run, go run, npm run) is not among them.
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
            "install",
            "list",
            "info",
            "why",
            "--version",
            "build",
            "lint",
        ],
    ),
    ("bun", &["test", "install", "i", "--version", "build"]),
    (
        "go",
        &["build", "test", "vet", "fmt", "list", "version", "env"],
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
    let overwrites = command
        .redirects
        .iter()
        .any(|redirect| redirect.overwrites() && !scratch(&redirect.target));
    if overwrites {
        return false;
    }
    let argv = unwrap(&command.argv);
    let Some((&program, args)) = argv.split_first() else {
        // Redirects alone, or a bare wrapper such as env. A wrapper given
        // options and no command (env -S "rm -rf x") runs one that cannot be
        // read.
        return command.argv.len() <= 1;
    };
    let has = |words: &[&str]| args.iter().any(|arg| words.contains(arg));
    let flag = |letter: char| short_flag(args, letter);
    let long = |prefixes: &[&str]| {
        args.iter()
            .any(|arg| prefixes.iter().any(|prefix| arg.starts_with(prefix)))
    };

    match program {
        "sed" | "gsed" => sed_harmless(args),
        "awk" | "gawk" => {
            !long(&[
                "-i",
                "-f",
                "-E",
                "-l",
                "--file",
                "--include",
                "--exec",
                "--load",
            ]) && !args
                .iter()
                .any(|arg| arg.contains("system(") || arg.contains(['>', '|']))
        }
        "find" => !args.iter().any(|arg| {
            matches!(*arg, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")
                || arg.starts_with("-fprint")
                || arg.starts_with("-fls")
        }),
        "tee" => has(&["-a", "--append"]),
        "git" => git_harmless(args),
        "gh" => gh_harmless(args),
        "curl" => curl_harmless(args),
        "make" => make_harmless(args),
        "yq" => !flag('i') && !flag('s') && !long(&["--inplace", "--split-exp"]),
        "sort" => !flag('o') && !long(&["--output", "--compress-program"]),
        "fd" => !flag('x') && !flag('X') && !long(&["--exec"]),
        "rg" => !long(&["--pre=", "--hostname-bin"]) && !has(&["--pre"]),
        "tree" => !flag('o'),
        "base64" => !flag('o') && !long(&["--output"]),
        "uniq" => operands(args, &["-f", "-s", "-w"]).len() < 2,
        "xxd" => operands(args, &["-c", "-g", "-l", "-s", "-o", "-n"]).len() < 2,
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

/// Whether a redirect target is a harmless device or a scratch file.
fn scratch(target: &str) -> bool {
    crate::shell::harmless_device(target)
        || (!target.contains("..") && SCRATCH.iter().any(|folder| target.starts_with(folder)))
}

/// A program's name without its folder: /usr/bin/env is env. A relative
/// path (./test, scripts/sort) names a script of the project and keeps its
/// folder, as does a word with spaces, which is text and not a program.
fn base(word: &str) -> &str {
    if word.starts_with('/') && !word.contains(char::is_whitespace) {
        word.rsplit('/').next().unwrap_or(word)
    } else {
        word
    }
}

/// Whether a short option, alone or in a cluster such as -uf, is `letter`.
fn short_flag(args: &[&str], letter: char) -> bool {
    args.iter()
        .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letter))
}

/// The words that are not options, skipping the value of each option in
/// `valued`. A word after -- is an operand.
fn operands<'a>(args: &[&'a str], valued: &[&str]) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut words = args.iter();

    while let Some(&arg) = words.next() {
        if arg == "--" {
            found.extend(words.by_ref());
        } else if valued.contains(&arg) {
            words.next();
        } else if !arg.starts_with('-') || arg == "-" {
            found.push(arg);
        }
    }

    found
}

/// Whether sed's arguments only print: no in-place edit, no script file and
/// no command in a script that writes a file (w, W), runs one (e) or reads
/// one (r).
fn sed_harmless(args: &[&str]) -> bool {
    if short_flag(args, 'i')
        || short_flag(args, 'f')
        || args
            .iter()
            .any(|arg| arg.starts_with("--in-place") || arg.starts_with("--file"))
    {
        return false;
    }

    let mut scripts = Vec::new();
    let mut first = None;
    let mut expressions = false;
    let mut words = args.iter().copied();

    while let Some(arg) = words.next() {
        if arg == "-e" || arg == "--expression" {
            expressions = true;
            scripts.extend(words.next());
        } else if let Some(script) = arg.strip_prefix("--expression=") {
            expressions = true;
            scripts.push(script);
        } else if arg == "-l" || arg == "--line-length" {
            words.next();
        } else if arg.starts_with('-') && !arg.starts_with("--") && arg.contains('e') {
            // -ne script, or the script attached: -es/a/b/
            expressions = true;
            match arg.split_once('e') {
                Some((_, "")) => scripts.extend(words.next()),
                Some((_, script)) => scripts.push(script),
                None => {}
            }
        } else if !arg.starts_with('-') && first.is_none() {
            first = Some(arg);
        }
    }
    if !expressions {
        scripts.extend(first);
    }

    !scripts.iter().any(|script| sed_acts(script))
}

/// Whether a sed script holds w, W, e or r as a command, or w or e as a flag
/// of s. Regexes, replacements and the text of a, i and c are skipped.
fn sed_acts(script: &str) -> bool {
    let chars: Vec<char> = script.chars().collect();
    let mut at = 0;

    while at < chars.len() {
        let command = chars[at];
        at += 1;
        match command {
            '/' => at = after(&chars, at, '/'),
            '\\' if at < chars.len() => at = after(&chars, at + 1, chars[at]),
            's' | 'y' if at < chars.len() => {
                let delimiter = chars[at];
                at = after(&chars, after(&chars, at + 1, delimiter), delimiter);
                while command == 's' && at < chars.len() && !" \t\n;}".contains(chars[at]) {
                    if matches!(chars[at], 'w' | 'e') {
                        return true;
                    }
                    at += 1;
                }
            }
            'a' | 'i' | 'c' => at = until(&chars, at, "\n"),
            ':' | 'b' | 't' | 'T' => at = until(&chars, at, ";\n"),
            'w' | 'W' | 'e' | 'r' => return true,
            _ => {}
        }
    }

    false
}

/// The index after the next `delimiter` that a backslash does not escape.
fn after(chars: &[char], mut at: usize, delimiter: char) -> usize {
    while at < chars.len() {
        if chars[at] == '\\' {
            at += 2;
        } else if chars[at] == delimiter {
            return at + 1;
        } else {
            at += 1;
        }
    }

    chars.len()
}

/// The index of the next of `stops`, or the end.
fn until(chars: &[char], at: usize, stops: &str) -> usize {
    chars[at..]
        .iter()
        .position(|c| stops.contains(*c))
        .map_or(chars.len(), |found| at + found)
}

/// gh subcommand verbs that only read.
const GH_READING: &[&str] = &[
    "view", "list", "ls", "status", "diff", "checks", "search", "browse", "get", "watch",
];

/// Whether gh's arguments do no harm: no destroying word, and a read: gh api
/// (see [`gh_api_harmless`]), a search, a browse, a status, or another
/// command's read verb (pr view, issue list). Any other verb changes
/// something (pr merge, issue create, workflow run) and is asked about.
fn gh_harmless(args: &[&str]) -> bool {
    if args.iter().any(|arg| destroying(arg)) {
        return false;
    }
    let words: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .collect();

    match words.first() {
        None => true,
        Some(&"api") => gh_api_harmless(args),
        Some(&("search" | "browse" | "status" | "help" | "version")) => true,
        Some(_) => words.get(1).is_some_and(|verb| GH_READING.contains(verb)),
    }
}

/// Whether gh api only reads: no method but GET (a field or input without a
/// method is a POST), and for the GraphQL API no mutation in any argument
/// and a query it can read (not from a file or a substitution, which leaves
/// `query=` with no value).
fn gh_api_harmless(args: &[&str]) -> bool {
    let mut explicit = false;

    for (at, arg) in args.iter().enumerate() {
        let method = if let Some(value) = arg.strip_prefix("--method=") {
            Some(value)
        } else if *arg == "--method" {
            args.get(at + 1).copied()
        } else if arg.starts_with('-') && !arg.starts_with("--") && arg.contains('X') {
            let (_, value) = arg.split_once('X').unwrap_or_default();
            if value.is_empty() {
                args.get(at + 1).copied()
            } else {
                Some(value.strip_prefix('=').unwrap_or(value))
            }
        } else {
            continue;
        };

        explicit = true;
        if !method.is_some_and(|method| method.eq_ignore_ascii_case("get")) {
            return false;
        }
    }
    let graphql = args
        .iter()
        .any(|arg| *arg == "graphql" || arg.ends_with("/graphql"));
    let fields = short_flag(args, 'f')
        || short_flag(args, 'F')
        || args.iter().any(|arg| {
            arg.starts_with("--field")
                || arg.starts_with("--raw-field")
                || arg.starts_with("--input")
        });
    let mutation = args
        .iter()
        .any(|arg| arg.to_ascii_lowercase().contains("mutation"));

    if (graphql || fields) && mutation {
        return false;
    }
    if graphql {
        return !args.iter().any(|arg| {
            arg.contains("=@")
                || arg.contains("$(")
                || arg.contains('`')
                || arg.ends_with('=')
                || arg.starts_with("--input")
        });
    }

    explicit || !fields
}

/// curl's short options that stand alone.
const CURL_PLAIN: &str = "sSLIfkvigG46nNpqRjJZ#hV0123";
/// curl's short options that take a value and do nothing else with it.
const CURL_VALUED: &str = "AbCeEHmPrtuUxyYz";

/// What a curl long option does.
#[derive(Clone, Copy, PartialEq)]
enum Curl {
    /// Stands alone and does no harm.
    Flag,
    /// Takes a value and does no harm with it.
    Valued,
    /// Writes the file its value names, which must be scratch.
    Writing,
    /// Sets the method, which must be GET.
    Request,
    /// Sends or runs something, whatever its value.
    Sending,
    /// Formats output; %output{file} in it writes a file.
    WriteOut,
}

/// The curl long options known to be harmless, or to be checked by their
/// value. Any other option fails closed.
const CURL_LONG: &[(&str, Curl)] = &[
    ("silent", Curl::Flag),
    ("show-error", Curl::Flag),
    ("location", Curl::Flag),
    ("location-trusted", Curl::Flag),
    ("fail", Curl::Flag),
    ("fail-with-body", Curl::Flag),
    ("head", Curl::Flag),
    ("include", Curl::Flag),
    ("verbose", Curl::Flag),
    ("compressed", Curl::Flag),
    ("insecure", Curl::Flag),
    ("globoff", Curl::Flag),
    ("ipv4", Curl::Flag),
    ("ipv6", Curl::Flag),
    ("no-buffer", Curl::Flag),
    ("no-progress-meter", Curl::Flag),
    ("progress-bar", Curl::Flag),
    ("get", Curl::Flag),
    ("http1.1", Curl::Flag),
    ("http2", Curl::Flag),
    ("tcp-nodelay", Curl::Flag),
    ("remote-time", Curl::Flag),
    ("basic", Curl::Flag),
    ("digest", Curl::Flag),
    ("anyauth", Curl::Flag),
    ("max-time", Curl::Valued),
    ("connect-timeout", Curl::Valued),
    ("retry", Curl::Valued),
    ("retry-delay", Curl::Valued),
    ("retry-max-time", Curl::Valued),
    ("user-agent", Curl::Valued),
    ("header", Curl::Valued),
    ("user", Curl::Valued),
    ("referer", Curl::Valued),
    ("range", Curl::Valued),
    ("proxy", Curl::Valued),
    ("noproxy", Curl::Valued),
    ("cookie", Curl::Valued),
    ("cacert", Curl::Valued),
    ("cert", Curl::Valued),
    ("key", Curl::Valued),
    ("url", Curl::Valued),
    ("limit-rate", Curl::Valued),
    ("resolve", Curl::Valued),
    ("max-redirs", Curl::Valued),
    ("interface", Curl::Valued),
    ("oauth2-bearer", Curl::Valued),
    ("request-target", Curl::Valued),
    ("output", Curl::Writing),
    ("dump-header", Curl::Writing),
    ("cookie-jar", Curl::Writing),
    ("stderr", Curl::Writing),
    ("trace", Curl::Writing),
    ("trace-ascii", Curl::Writing),
    ("etag-save", Curl::Writing),
    ("libcurl", Curl::Writing),
    ("hsts", Curl::Writing),
    ("alt-svc", Curl::Writing),
    ("request", Curl::Request),
    ("write-out", Curl::WriteOut),
    ("remote-name", Curl::Sending),
    ("remote-name-all", Curl::Sending),
    ("output-dir", Curl::Sending),
    ("form", Curl::Sending),
    ("form-string", Curl::Sending),
    ("upload-file", Curl::Sending),
    ("json", Curl::Sending),
    ("data", Curl::Sending),
    ("data-ascii", Curl::Sending),
    ("data-binary", Curl::Sending),
    ("data-raw", Curl::Sending),
    ("data-urlencode", Curl::Sending),
    ("config", Curl::Sending),
    ("quote", Curl::Sending),
    ("variable", Curl::Sending),
];

/// What a long option may be: its own kind when the name is exact, else the
/// kind of each option it abbreviates, as curl accepts. An unknown name is
/// none.
fn curl_long(name: &str) -> Vec<Curl> {
    if let Some((_, kind)) = CURL_LONG.iter().find(|(full, _)| *full == name) {
        return vec![*kind];
    }

    CURL_LONG
        .iter()
        .filter(|(full, _)| full.starts_with(name))
        .map(|(_, kind)| *kind)
        .collect()
}

/// Whether curl only fetches: it writes no file outside scratch folders and
/// sends no body or method but GET. Short options are read one letter at a
/// time, so -sSLo file and -XDELETE are seen; a letter it does not know, and
/// any long option it does not know to be harmless, fails closed.
fn curl_harmless(args: &[&str]) -> bool {
    let mut words = args.iter().copied();

    while let Some(arg) = words.next() {
        if arg == "--" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, value) = long.split_once('=').unwrap_or((long, ""));
            let kinds = curl_long(name);
            let all = |kind: Curl| !kinds.is_empty() && kinds.iter().all(|found| *found == kind);
            let given = if long.contains('=') {
                Some(value)
            } else {
                words.clone().next()
            };
            let fine = if all(Curl::Valued) {
                if !long.contains('=') {
                    words.next();
                }
                true
            } else if all(Curl::Writing) {
                given.is_some_and(scratch)
            } else if all(Curl::Request) {
                given.is_some_and(|method| method.eq_ignore_ascii_case("get"))
            } else if all(Curl::WriteOut) {
                given.is_some_and(|text| !text.contains("output{"))
            } else {
                all(Curl::Flag)
            };
            if !fine {
                return false;
            }
            continue;
        }
        if !arg.starts_with('-') {
            continue;
        }
        let letters = &arg[1..];
        if !letters.is_ascii() {
            return false;
        }
        for (at, letter) in letters.char_indices() {
            let attached = &letters[at + 1..];
            let mut value = || {
                if attached.is_empty() {
                    words.next()
                } else {
                    Some(attached)
                }
            };
            match letter {
                'o' | 'c' | 'D' => {
                    if !value().is_some_and(scratch) {
                        return false;
                    }
                    break;
                }
                'X' => {
                    if !value().is_some_and(|method| method.eq_ignore_ascii_case("get")) {
                        return false;
                    }
                    break;
                }
                'w' => {
                    if value().is_none_or(|text| text.contains("output{")) {
                        return false;
                    }
                    break;
                }
                letter if CURL_VALUED.contains(letter) => {
                    let _ = value();
                    break;
                }
                letter if CURL_PLAIN.contains(letter) => {}
                _ => return false,
            }
        }
    }

    true
}

/// Whether make only prints or reports: a dry run, its version or the help
/// target. Any other target runs the project's recipes.
fn make_harmless(args: &[&str]) -> bool {
    if args.iter().any(|arg| {
        matches!(
            *arg,
            "-n" | "--dry-run"
                | "--just-print"
                | "--recon"
                | "-q"
                | "--question"
                | "-v"
                | "--version"
        )
    }) {
        return true;
    }
    let targets: Vec<&str> = args
        .iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .collect();

    !targets.is_empty() && targets.iter().all(|target| *target == "help")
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
        // from a branch here: only a new or switched-to branch is left alone,
        // and not when forced, which discards changes there too.
        "checkout" => {
            !(has(&["-b", "-B", "--orphan", "-"]) || rest.is_empty())
                || short('f')
                || rest.iter().any(|arg| long_option(arg, "--force"))
        }
        // These run a command for each commit.
        "rebase" => short('x') || rest.iter().any(|arg| long_option(arg, "--exec")),
        // These write their diff to a file.
        "diff" | "log" | "show" => rest
            .iter()
            .any(|arg| *arg == "--output" || arg.starts_with("--output=")),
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

/// Whether a long option is `name` or an abbreviation of it, which git
/// accepts when it is unambiguous, with or without a =value.
fn long_option(arg: &str, name: &str) -> bool {
    let word = arg.split_once('=').map_or(arg, |(word, _)| word);

    word.len() > 2 && word.starts_with("--") && name.starts_with(word)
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
                call: Default::default(),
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
            "env RUST_LOG=debug cargo test",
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

    /// Each command must be asked about when `asked` and left alone when not.
    fn check(commands: &[&str], asked: bool) {
        for command in commands {
            assert_eq!(may_destroy(command), asked, "{command}");
        }
    }

    #[test]
    fn curl_is_read_by_the_letter_and_by_the_attached_value() {
        check(
            &[
                "curl -XDELETE https://api.example.com/items/1",
                "curl -sXDELETE https://api.example.com/items/1",
                "curl -XPOST https://api.example.com/items",
                "curl -sSLX POST https://api.example.com/items",
                "curl -sSLo file https://example.com/x",
                "curl -sSLO https://example.com/x.tgz",
                "curl -sd '{\"a\":1}' https://api.example.com",
                "curl -ofile https://example.com/x",
                "curl -o /tmp/../home/x https://example.com/x",
                "curl --output=file https://example.com/x",
                "curl --output file https://example.com/x",
                "curl --outp file https://example.com/x",
                "curl --request=DELETE https://api.example.com/x",
                "curl --request DELETE https://api.example.com/x",
                "curl --req DELETE https://api.example.com/x",
                "curl --re=GET https://api.example.com/x",
                "curl --=x https://example.com",
                "curl --expand-output x https://example.com",
                "curl --expand-data x https://example.com",
                "curl --expand-url x",
                "curl --create-file-mode 0777 https://example.com",
                "curl --unknown-flag https://example.com",
                "curl --write-o '%output{x}' https://example.com",
                "curl --writ=%output{x} https://example.com",
                "curl --s https://example.com",
                "curl --c https://example.com",
                "curl --pro https://example.com",
                "curl --cookie-j jar.txt https://example.com",
                "curl --dump-h h.txt https://example.com",
                "curl --out file https://example.com",
                "curl -K config https://example.com",
                "curl --config c https://example.com",
                "curl -T file https://example.com/up",
                "curl --upload-file f https://example.com/up",
                "curl -F a=b https://example.com",
                "curl --form a=b https://example.com",
                "curl --data-binary @f https://example.com",
                "curl --data-urlencode a=b https://example.com",
                "curl --json '{}' https://example.com",
                "curl --remote-name https://example.com/x",
                "curl -D headers.txt https://example.com",
                "curl -c jar.txt https://example.com",
                "curl --cookie-jar jar.txt https://example.com",
                "curl --trace /var/x https://example.com",
                "curl -Q 'DELE x' ftp://example.com",
                "curl -w '%output{x}' https://example.com",
                "curl --write-out=%output{x} https://example.com",
                "curl -sSB https://example.com",
                "curl -sé https://example.com",
                "curl -o",
                "curl -X",
                "curl -w",
                "curl --output",
            ],
            true,
        );
        check(
            &[
                "curl -sSL https://example.com",
                "curl -s -o /tmp/x.json https://example.com",
                "curl -sSLo /tmp/x https://example.com/x",
                "curl -o/tmp/x https://example.com/x",
                "curl -o /dev/null https://example.com",
                "curl -XGET https://example.com",
                "curl -X get https://example.com",
                "curl -sSLXGET https://example.com",
                "curl -I https://example.com",
                "curl --head https://example.com",
                "curl -H 'Accept: x' -A ua -m 5 -u user:pass https://example.com",
                "curl -H '-x: y' https://example.com",
                "curl -Aua https://example.com",
                "curl --cookie 'a=b' https://example.com",
                "curl --cookie=a=b https://example.com",
                "curl --sil https://example.com",
                "curl --writ '%{http_code}' https://example.com",
                "curl --request-target /x https://example.com",
                "curl --compressed --insecure --include -k https://example.com",
                "curl --header '-o: x' --user-agent ua https://example.com",
                "curl --cookie-jar /tmp/j https://example.com",
                "curl --dump-header /tmp/h https://example.com",
                "curl --silent --location --fail --show-error https://example.com",
                "curl --max-time 5 --retry 2 --connect-timeout 3 https://example.com",
                "curl --request GET https://example.com",
                "curl --request=GET https://example.com",
                "curl --output=/tmp/x https://example.com",
                "curl --output /tmp/x https://example.com",
                "curl -D /tmp/h -c /tmp/j https://example.com",
                "curl -w '%{http_code}' https://example.com",
                "curl --write-out '%{http_code}' https://example.com",
                "curl -sS -- https://example.com -o",
                "curl -s - https://example.com",
            ],
            false,
        );
    }

    #[test]
    fn gh_methods_are_read_in_every_form_and_graphql_mutations_are_asked_about() {
        check(
            &[
                "gh api --method=DELETE repos/a/b",
                "gh api --method DELETE repos/a/b",
                "gh api --method PATCH repos/a/b",
                "gh api -XDELETE repos/a/b",
                "gh api -X=PUT repos/a/b",
                "gh api -iXPOST repos/a/b",
                "gh api repos/a/b -X",
                "gh api graphql -f query='mutation { deleteIssue(input: {}) { id } }'",
                "gh api graphql -f query='MUTATION{x}'",
                "gh api graphql -F query=@q.graphql",
                "gh api graphql -f query=\"$(cat q.graphql)\"",
                "gh api graphql -f query=`cat q.graphql`",
                "gh api graphql -f query=\"`cat q.graphql`\"",
                "gh api graphql -f query=$(cat q.graphql)",
                "gh api graphql --input q.json",
                "gh api graphql --input=q.json",
                "gh api /graphql -f query='mutation { x }'",
                "gh api https://api.github.com/graphql -f query='mutation { x }'",
                "gh api graphql --raw-field query='mutation { x }'",
                "gh api graphql -f query='query { x }' -f note=mutation",
                "gh api -X GET repos/a/b -f q=mutation",
                "gh api repos/a/b/issues -f title=x",
                "gh api repos/a/b/issues -F title=x",
                "gh api repos/a/b/issues -ftitle=x",
                "gh api repos/a/b/issues --field title=x",
                "gh api repos/a/b/issues --raw-field title=x",
                "gh api repos/a/b/issues --input body.json",
                "gh api repos/a/b --input-file-name",
                "gh pr merge 12",
                "gh pr close 12",
                "gh pr create --title x",
                "gh pr edit 1 --title x",
                "gh issue create -t x",
                "gh issue close 1",
                "gh issue edit 1",
                "gh workflow run ci.yml",
                "gh release create v1",
                "gh repo create x",
                "gh run rerun 1",
                "gh gist create f",
                "gh extension exec x",
                "gh alias set a b",
                "gh label create x",
                "gh auth login",
                "gh repo clone a/b",
            ],
            true,
        );
        check(
            &[
                "gh api graphql -f query='query { viewer { login } }'",
                "gh api graphql -f query='query($owner: String!) { repository(owner: $owner) { id } }' -f owner=a",
                "gh api -X GET repos/a/b",
                "gh api -XGET repos/a/b",
                "gh api -X GET search/issues -f q=x",
                "gh api --method GET search/issues -F q=x",
                "gh api /graphql -f query='query { viewer { login } }'",
                "gh api https://api.github.com/graphql -f query='query { x }'",
                "gh pr view 12",
                "gh pr list --search mutation",
                "gh issue list -L 5",
                "gh pr diff 1",
                "gh pr checks 1",
                "gh run view 1",
                "gh run list",
                "gh search issues foo",
                "gh browse",
                "gh status",
                "gh repo view a/b",
                "gh auth status",
                "gh config get editor",
                "gh --version",
                "gh help",
                "gh version",
                "gh",
                "gh api -X=GET repos/a/b",
                "gh api --method=GET repos/a/b",
                "gh api --method get repos/a/b",
                "gh api -H 'X-GitHub-Api-Version: 2022-11-28' repos/a/b",
                "gh api repos/a/b --maxX=3",
                "gh pr list --json number -q '.[] | select(.x == \"X\")'",
            ],
            false,
        );
    }

    #[test]
    fn programs_that_run_project_code_are_asked_about() {
        check(
            &[
                "cargo run",
                "cargo run --release -- --flag",
                "env RUST_LOG=debug cargo run",
                "go run main.go",
                "npm run build",
                "npm run test",
                "pnpm run build",
                "yarn run lint",
                "bun run dev",
                "make",
                "make test",
                "make build",
                "make -j4",
                "make -j4 all",
                "make help test",
                "make install",
            ],
            true,
        );
        check(
            &[
                "cargo build",
                "cargo test -p chauffeur-core",
                "go test ./...",
                "go build ./...",
                "npm test",
                "pnpm build",
                "bun test",
                "yarn lint",
                "make help",
                "make help help",
                "make -n build",
                "make --dry-run test",
                "make --just-print",
                "make --recon all",
                "make -q all",
                "make --question all",
                "make -v",
                "make --version",
            ],
            false,
        );
    }

    #[test]
    fn readers_that_write_or_run_with_a_flag_are_asked_about() {
        check(
            &[
                "yq -i '.a = 1' config.yaml",
                "yq eval -i '.a = 1' config.yaml",
                "yq --inplace '.a = 1' config.yaml",
                "yq -s '.a' config.yaml",
                "yq --split-exp '.a' config.yaml",
                "sort -o out.txt in.txt",
                "sort -ro out.txt in.txt",
                "sort --output=out.txt in.txt",
                "sort --compress-program=./x in.txt",
                "fd -x rm",
                "fd -e tmp -X rm",
                "fd -HIx rm",
                "fd --exec rm",
                "fd --exec-batch rm",
                "rg --pre ./script pattern",
                "rg --pre=./script pattern",
                "rg --hostname-bin ./x pattern",
                "tree -o out.txt",
                "tree -aCo out.txt",
                "uniq in.txt out.txt",
                "uniq -c in.txt out.txt",
                "uniq -- in.txt out.txt",
                "uniq - out.txt",
                "xxd -r in.hex out.bin",
                "xxd -r -p in.hex out.bin",
                "xxd in.bin out.hex",
                "base64 -o out.txt in.txt",
                "base64 --output=out.txt in.txt",
            ],
            true,
        );
        check(
            &[
                "yq '.a' config.yaml",
                "yq eval '.a' config.yaml",
                "sort -u file",
                "sort -rn -k2 file",
                "fd -e rs",
                "fd -t f pattern",
                "rg --pretty x",
                "rg --pre-glob '*.gz' x",
                "rg -n pre src",
                "tree -L 2",
                "uniq file",
                "uniq -c file",
                "uniq -f 1 file",
                "uniq -s 2 -w 4 file",
                "uniq -- file",
                "uniq -",
                "xxd file",
                "xxd -p file",
                "xxd -r -p in.hex",
                "xxd -s 4 -l 16 -c 8 file",
                "base64 -d file",
                "base64 file",
            ],
            false,
        );
    }

    #[test]
    fn sed_and_awk_are_asked_about_when_their_script_writes_or_runs() {
        check(
            &[
                "sed -i s/a/b/ file",
                "sed --in-place s/a/b/ file",
                "sed -f script.sed file",
                "sed -nf script.sed file",
                "sed --file=script.sed file",
                "sed 's/a/b/w out.txt' file",
                "sed 's/a/b/gw out.txt' file",
                "sed 's/a/b/e' file",
                "sed 's/a/b/pe' file",
                "sed -n '/x/w out.txt' file",
                "sed -n '1,5W out.txt' file",
                "sed -e p -e 'w out.txt' file",
                "sed -ne 'w out.txt' file",
                "sed -es/a/b/w file",
                "sed --expression='w out.txt' file",
                "sed --expression 'w out.txt' file",
                "sed '1r other.txt' file",
                "sed 'e echo hi' file",
                "sed '$!{w out.txt\n}' file",
                "sed 'y/abc/xyz/;w out.txt' file",
                "sed '\\,x,w out.txt' file",
                "sed '/a/{p;w out.txt}' file",
                "sed 'a text\nw out.txt' file",
                "sed ':a;N;$!ba;w out.txt' file",
                "sed -l 5 'w out.txt' file",
                "sed --line-length 5 'w out.txt' file",
                "sed 's/a/b/;w out.txt' file",
                "sed 's/a/b/ ; w out.txt' file",
                "awk '{ print | \"sh\" }' file",
                "awk '{ \"date\" | getline x }' file",
                "awk -f prog.awk file",
                "awk -fprog.awk file",
                "awk -i inplace '{print}' file",
                "awk -iinplace '{print}' file",
                "awk --file=prog.awk file",
                "gawk --include lib.awk '{print}' file",
                "gawk -E prog.awk file",
                "gawk -l ext '{print}' file",
                "gawk --exec prog.awk file",
                "gawk --load ext '{print}' file",
                "awk 'BEGIN { system(\"rm x\") }'",
                "awk '{ print > \"out.txt\" }' file",
            ],
            true,
        );
        check(
            &[
                "sed -n 1,20p src/lib.rs",
                "sed -n 1,80p src/web/new/server.rs",
                "sed -n '/warn/p' file",
                "sed -n '/error/,/end/p' file",
                "sed 's/foo/bar/g' file",
                "sed 's/a/b/;s/c/d/' file",
                "sed 's/\\r$//' file",
                "sed -E 's/(a|b)/x/' file",
                "sed -n -e '1,5p' file",
                "sed -ne 1p file",
                "sed --expression=p file",
                "sed '/^$/d' file",
                "sed 'y/abc/xyz/' file",
                "sed '1a hello with w and e' file",
                "sed '1i\\\nthe words' file",
                "sed -n '$p' file",
                "sed ':a;N;$!ba;s/\\n/ /g' file",
                "sed '$!N;s/\\n/ /' file",
                "sed -l 5 p file",
                "sed --line-length 5 p file",
                "sed s file",
                "sed y file",
                "sed '\\\\' file",
                "sed 's/a/b/' src/web/new/run/e.rs",
                "sed",
                "awk '{print $1}' file",
                "awk -F: '{print $1}' file",
                "gawk -v x=1 'BEGIN{print x}'",
                "awk -F, -v OFS=- '{print}' file",
            ],
            false,
        );
    }

    #[test]
    fn a_program_named_by_a_relative_path_or_by_options_alone_is_unknown() {
        check(
            &[
                "./test",
                "scripts/test",
                "./sort file",
                "./date",
                "./wipe.sh",
                "bin/ls",
                "~/bin/rg x",
                "env -S 'rm -rf x'",
                "env --split-string='rm -rf x'",
                "env -S",
                "timeout 30",
                "nice -n 5",
                "./env rm -rf x",
            ],
            true,
        );
        check(
            &[
                "test -f file",
                "[ -f file ]",
                "sort file",
                "/usr/bin/sort file",
                "/bin/cat file",
                "/usr/bin/env cat file",
                "env",
                "time",
                "> /dev/null",
            ],
            false,
        );

        let leftover = |text: &str| crate::shell::Command {
            argv: vec![text.into()],
            ..Default::default()
        };
        assert!(!harmless(&leftover("/bin/rm /tmp/true")));
        assert!(!harmless(&leftover("/bin/cat x /tmp/date")));
        assert!(!harmless(&leftover("rm -rf /tmp/true")));
        assert!(harmless(&leftover("/bin/true")));
        assert!(may_destroy(&format!(
            "{}/bin/rm /tmp/true{}",
            "echo \"$(".repeat(9),
            ")\"".repeat(9)
        )));
    }

    #[test]
    fn redirects_to_disks_and_both_stream_redirects_overwrite() {
        check(
            &[
                "echo x >& notes.md",
                "echo x &> notes.md",
                "echo x > /dev/sda",
                "cat x > /dev/disk2",
                "echo x 2> /dev/nvme0n1",
                "echo x >| /dev/sdb1",
                "echo x >> /dev/sda",
                "echo x 2>> /dev/disk2",
                "echo \"$(echo ')'; rm -rf x)\"",
                "echo \"$(echo \"a)b\"; rm -rf x)\"",
                "cat <<EOF\n$(rm -rf x)\nEOF",
                "cat <<EOF\n`rm -rf x`\nEOF",
                "cat <<-EOF\n\t$(rm -rf x)\n\tEOF",
                "git commit -m \"$(cat <<'EOF'\nfix: don't crash\nEOF\n)\" && git push --force",
                "git commit -m \"$(cat <<EOF\nfix: don't crash\nEOF\n)\" && git push --force",
                "git commit -m \"$(cat <<EOF\nfix: don't $(rm -rf x)\nEOF\n)\"",
            ],
            true,
        );
        check(
            &[
                "cargo test >& /tmp/out.txt",
                "cargo test &> /tmp/out.txt",
                "cargo test >> notes.md 2>&1",
                "cargo test 2>&1",
                "cargo test >&2",
                "echo x > /dev/tty",
                "echo x >> /dev/null",
                "echo x > /dev/fd/2",
                "echo x > /dev/stdout",
                "echo x 2> /dev/stderr",
                "cat <<'EOF'\n$(rm -rf x)\nEOF",
                "git commit -m \"$(cat <<'EOF'\nfix: don't crash\nEOF\n)\" && git push origin feat/x",
                "git commit -m \"$(cat <<EOF\nfix: don't crash\nEOF\n)\" && git push -u origin feat/x",
                "cat <<EOF\nplain text (and) more\nEOF",
                "cat <<EOF\n\\$(rm -rf x)\nEOF",
            ],
            false,
        );
    }

    #[test]
    fn git_forced_checkouts_diff_outputs_and_rebase_commands_are_asked_about() {
        check(
            &[
                "git checkout -f -b x",
                "git checkout -fb x",
                "git checkout -B x --force",
                "git checkout --force -b x",
                "git checkout --forc -b x",
                "git checkout --f -b x",
                "git diff --output=out.txt",
                "git diff --output out.txt",
                "git log --output=out.txt",
                "git show --output=out.txt HEAD",
                "git rebase -x 'make test' main",
                "git rebase -ix 'make test'",
                "git rebase --exec 'make test' main",
                "git rebase --exec='make test' main",
                "git rebase --ex 'make test' main",
            ],
            true,
        );
        check(
            &[
                "git checkout -b x",
                "git checkout -B x",
                "git checkout --orphan x",
                "git checkout -",
                "git checkout -b x -- file",
                "git diff --stat",
                "git diff --output-indicator-new=+",
                "git log --oneline",
                "git rebase main",
                "git rebase -i --autosquash main",
                "git rebase --onto a b",
                "git rebase -X theirs main",
            ],
            false,
        );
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

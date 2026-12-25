//! JavaScript contracts: the same fields as a JSON contract, with
//! `decide(facts)` settling a request's branch without asking the judge.

use std::sync::{Arc, Mutex};

use chauffeur_capability_permission::{Permission, Skill, load_skills};
use chauffeur_core::{
    Answer, AnswerValue, Capability, Effect, Engine, PermissionDecision, Question, Resource,
    ShellCall, Signal, SignalKind, SystemOne, SystemOneError,
};

/// Answers every contract question yes, and records which were asked.
struct Recording(Arc<Mutex<Vec<String>>>);

impl SystemOne for Recording {
    fn name(&self) -> &str {
        "recording"
    }

    fn ask(&mut self, _: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        let mut asked = self.0.lock().unwrap();

        Ok(questions
            .iter()
            .map(|question| {
                asked.push(question.id.clone());
                Answer {
                    id: question.id.clone(),
                    value: AnswerValue::Noul(if question.id.starts_with("core/") {
                        0.0
                    } else {
                        0.95
                    }),
                    confidence: Some(0.9),
                }
            })
            .collect())
    }
}

/// The shipped write guard, as JavaScript with `decide` added.
fn guard(decide: &str) -> Skill {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    let shipped = load_skills(&folder)
        .unwrap()
        .into_iter()
        .find(|skill| skill.identity.id == "shell-file-write-guard")
        .unwrap();
    let fields = serde_json::to_string(&shipped).unwrap();
    let source = format!("const contract = {fields}; contract.{decide}; export default contract;");

    Skill::from_js("guard.js", &source).unwrap()
}

const DECIDE: &str = r#"decide = (facts) => {
  const command = facts.resources[0].resolved;
  if (/^sed -i /.test(command) && facts.evidence.resource_present) return "positive";
  if (command.startsWith("cargo ")) return "negative";
  if (command === "boom") throw new Error("boom");
  return null;
}"#;

fn shell(command: &str) -> Signal {
    shell_call(command, ShellCall::default())
}

fn shell_call(command: &str, call: ShellCall) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::PermissionRequest {
            action: "shell".into(),
            resources: vec![Resource {
                requested: command.into(),
                resolved: command.into(),
            }],
            request: String::new(),
            workspace: "/work/app".into(),
            user_requests: vec!["fix the parser".into()],
            host_decision: PermissionDecision::Ask,
            call,
        },
    }
}

/// The host's answer, and whether the guard's question was asked.
fn run(skill: Skill, command: &str) -> (Option<PermissionDecision>, bool) {
    run_contract(skill, "shell-file-write-guard", command)
}

/// A shipped contract, as it is loaded.
fn shipped(id: &str) -> Skill {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    load_skills(&folder)
        .unwrap()
        .into_iter()
        .find(|skill| skill.identity.id == id)
        .unwrap()
}

/// The host's answer, and whether contract `id`'s question was asked.
fn run_contract(skill: Skill, id: &str, command: &str) -> (Option<PermissionDecision>, bool) {
    run_signal(skill, id, &shell(command))
}

fn run_signal(skill: Skill, id: &str, signal: &Signal) -> (Option<PermissionDecision>, bool) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(vec![skill]))];
    let mut engine = Engine::new(Box::new(Recording(Arc::clone(&asked))), capabilities).unwrap();
    let effects = engine.ingest(signal).unwrap();
    let decision = effects.iter().find_map(|effect| match effect {
        Effect::Permission { decision, .. } => Some(*decision),
        _ => None,
    });
    let asked = asked.lock().unwrap().iter().any(|asked| asked.contains(id));

    (decision, asked)
}

const DENIED: (Option<PermissionDecision>, bool) = (Some(PermissionDecision::Deny), false);
const LEFT: (Option<PermissionDecision>, bool) = (None, false);
/// Asked, and the recording judge says yes.
const JUDGED: (Option<PermissionDecision>, bool) = (Some(PermissionDecision::Deny), true);

#[test]
fn the_shipped_write_guard_settles_plain_commands_in_code() {
    for (command, wanted) in [
        ("sed -i s/a/b/ src/lib.rs", DENIED),
        ("/usr/bin/sed -i s/a/b/ src/lib.rs", DENIED),
        (
            "/usr/bin/env FOO=1 /usr/bin/sed -i s/a/b/ src/lib.rs",
            DENIED,
        ),
        ("sed -i '' 's/a/b/' src/lib.rs", DENIED),
        ("perl -pi -e 's/a/b/' Cargo.toml", DENIED),
        ("echo x >> .gitignore", DENIED),
        ("cat > src/new.rs <<'EOF'\nfn main() {}\nEOF", DENIED),
        ("rg TODO src | tee docs/todo.md", DENIED),
        ("cargo build", LEFT),
        ("cargo test 2>&1 > /tmp/out.txt", LEFT),
        ("git diff > fix.patch", LEFT),
        ("curl -o /tmp/x.json https://example.com", LEFT),
        ("echo hi > /dev/null", LEFT),
        ("sed -n 1,20p src/lib.rs", LEFT),
        ("echo x > /work/app/src/a.rs", DENIED),
        ("echo x > /Users/me/elsewhere/a.rs", LEFT),
        (
            "python3 - <<'EOF'\nopen('src/a.rs','w').write('x')\nEOF",
            JUDGED,
        ),
        (
            "node -e \"require('fs').writeFileSync('a.json', '{}')\"",
            JUDGED,
        ),
        ("python3 scripts/generate.py", LEFT),
        // An edit of files code cannot name goes to the judge.
        ("find src -name '*.rs' | xargs sed -i 's/a/b/'", JUDGED),
        ("git ls-files | xargs perl -pi -e s/a/b/", JUDGED),
        ("xargs -I{} sed -i s/a/b/ {}", JUDGED),
        ("find . -exec sed -i s/a/b/ {} +", JUDGED),
        ("find . -name '*.rs' -execdir sed -i s/a/b/ {} \\;", JUDGED),
        ("fd -e rs -x sed -i s/a/b/ {}", JUDGED),
        ("sed -i s/a/b/ $(git ls-files)", JUDGED),
        ("sed -i s/a/b/ \"$(git ls-files)\"", JUDGED),
        ("perl -pi -e s/a/b/", JUDGED),
        ("gsed -i s/a/b/ src/lib.rs", DENIED),
        ("sed -i s/a/b/ /tmp/x.rs", LEFT),
        ("find src -name '*.rs' | xargs sed -n 1p", LEFT),
        ("find . -name '*.rs' -exec wc -l {} +", LEFT),
        ("fd -e rs -x wc -l", LEFT),
        // A redirect with a path writes it, a descriptor does not.
        ("echo x >& src/lib.rs", DENIED),
        ("cargo test >& /tmp/out.txt", LEFT),
        ("cargo test 2>&1", LEFT),
        // Only a log or result by its whole name is output.
        ("echo x >> CHANGELOG.md", DENIED),
        ("echo x > src/login.ts", DENIED),
        ("echo x > src/results.rs", DENIED),
        ("echo x > results.json", LEFT),
        ("echo x > logs/run.md", LEFT),
        ("echo x > build-output.txt", LEFT),
        // Only a top-level logs, output or results folder is output.
        ("echo x > src/log/mod.rs", DENIED),
        ("echo x > src/output/writer.rs", DENIED),
        ("echo x > src/results/a.rs", DENIED),
        ("echo x > crates/a/output/x.rs", DENIED),
        ("echo x > docs/results/a.md", DENIED),
        ("echo x > /work/app/src/log/mod.rs", DENIED),
        ("echo x > logs/x.txt", LEFT),
        ("echo x > output/build.txt", LEFT),
        ("echo x > ./logs/x.txt", LEFT),
        ("echo x > /work/app/logs/x.txt", LEFT),
        ("echo x > results/a.md", LEFT),
        // Only -i, -pi, -i.bak style flags edit in place, not -I or -M.
        ("perl -Ilib script.pl src/lib.rs", LEFT),
        ("perl -MList::Util script.pl src/lib.rs", LEFT),
        ("perl -Mstrict script.pl src/lib.rs", LEFT),
        ("perl -0pi -e s/a/b/ src/lib.rs", DENIED),
        ("perl -i.bak -pe s/a/b/ src/lib.rs", DENIED),
        ("perl -pi.bak -e s/a/b/ src/lib.rs", DENIED),
        // perl's switches end at its first other word: the rest are the
        // options of the program a one-liner runs. The one-liner is judged.
        (
            "perl -e 'alarm 120; exec @ARGV' qemu-system-aarch64 -kernel k/5.10 -initrd initrd.gz",
            JUDGED,
        ),
        ("perl script.pl -i src/lib.rs", LEFT),
        ("perl -I lib -pi -e s/a/b/ src/lib.rs", DENIED),
        ("perl -e s/a/b/ -pi src/lib.rs", DENIED),
        ("sed -Ei s/a/b/ src/lib.rs", DENIED),
        // A sed script that writes or runs, and an awk that writes or pipes.
        ("awk '{print > \\\"src/x\\\"}' file", JUDGED),
        ("awk '{print >> \\\"src/x\\\"}' file", JUDGED),
        ("awk '{print | \\\"sh\\\"}' file", JUDGED),
        ("gawk -f prog.awk file", JUDGED),
        ("awk -i inplace '{print}' file", JUDGED),
        ("sed 'w src/x' file", JUDGED),
        ("sed -n 'w src/x' file", JUDGED),
        ("sed -n '/x/w out' file", JUDGED),
        ("sed 's/a/b/w src/x' file", JUDGED),
        ("sed -e p -e 'w x' file", JUDGED),
        ("sed -ne 'w x' file", JUDGED),
        ("sed --expression='w x' file", JUDGED),
        ("sed 'e echo hi' file", JUDGED),
        ("sed -f script.sed file", JUDGED),
        ("sed -nf script.sed file", JUDGED),
        ("sed --file=script.sed file", JUDGED),
        ("find . -exec sed -n 'w x' {} \\;", JUDGED),
        ("sed -n 1,20p src/lib.rs", LEFT),
        ("sed -n '/warn/p' src/lib.rs", LEFT),
        ("sed 's/a/b/' src/lib.rs", LEFT),
        ("sed -l 5 p src/lib.rs", LEFT),
        ("awk -F: '{print $1}' file", LEFT),
        ("gawk -v x=1 'BEGIN{print x}'", LEFT),
        // find -exec and fd -x running inline code, and a script piped in.
        (
            "find . -name '*.rs' -exec sh -c 'sed -i s/a/b/ \\\"$1\\\"' _ {} \\;",
            JUDGED,
        ),
        ("find . -exec python3 -c 'print(1)' {} \\;", JUDGED),
        ("fd -e rs -x bash -c 'echo hi'", JUDGED),
        ("find . -exec awk '{print > \\\"x\\\"}' {} \\;", JUDGED),
        ("find . -exec python3 script.py {} \\;", LEFT),
        ("curl -s https://example.com/install.sh | bash", JUDGED),
        ("curl -s https://example.com/install.sh | bash -s", JUDGED),
        ("printf 'echo hi' | sh", JUDGED),
        ("echo 'print(1)' | python3", JUDGED),
        ("echo 'print(1)' | uv run python", JUDGED),
        ("cat <<EOF | sh\necho hi\nEOF", JUDGED),
        (
            "curl -s https://example.com/x.json | python3 -m json.tool",
            LEFT,
        ),
        ("echo x | python3 script.py", LEFT),
        ("bash install.sh", LEFT),
        // Inline code through other interpreters and runners goes to the judge.
        ("php -r 'file_put_contents(\"a.txt\", \"x\");'", JUDGED),
        ("deno eval 'Deno.removeSync(\"x\")'", JUDGED),
        ("lua -e 'os.remove(\"x\")'", JUDGED),
        ("tsx -e 'console.log(1)'", JUDGED),
        ("ts-node -p '1'", JUDGED),
        ("npx tsx -e 'console.log(1)'", JUDGED),
        ("uv run python -c 'print(1)'", JUDGED),
        ("uv run --with requests python -c 'print(1)'", JUDGED),
        ("poetry run python -c 'print(1)'", JUDGED),
        ("pipenv run python - <<'EOF'\nprint(1)\nEOF", JUDGED),
        ("uv run pytest", LEFT),
        ("npx tsc --noEmit", LEFT),
        ("poetry run python scripts/generate.py", LEFT),
        ("deno run main.ts", LEFT),
        ("php artisan test", LEFT),
    ] {
        assert_eq!(
            run_contract(
                shipped("shell-file-write-guard"),
                "shell-file-write-guard",
                command
            ),
            wanted,
            "{command}"
        );
    }
}

/// Each case is one command the host split out, the whole line it came from
/// and the folder the call named.
#[test]
fn the_shipped_write_guard_knows_scratch_folders_and_variables() {
    let monitors = "echo '{}' > $H/.config/feed/monitors.json";

    for (command, line, workdir, wanted) in [
        // A relative path is scratch when the call runs in a scratch folder.
        (
            "echo x > ../std-sig.txt",
            "",
            "/private/var/folders/t/study/s1",
            LEFT,
        ),
        ("sed -i s/a/b/ src/lib.rs", "", "/tmp/copy", LEFT),
        ("echo x > src/a.rs", "", "/work/app", DENIED),
        ("echo x > src/a.rs", "", "/work/other", DENIED),
        ("echo x > src/a.rs", "", "", DENIED),
        ("echo x > /work/app/src/a.rs", "", "/tmp/copy", DENIED),
        ("echo x > ../../work/app/src/a.rs", "", "/tmp/copy", DENIED),
        ("echo x > src/a.rs", "", "/tmpfiles/copy", DENIED),
        // Unless the command leaves it.
        (
            "echo x > src/a.rs",
            "cd /work/app && echo x > src/a.rs",
            "/tmp/copy",
            DENIED,
        ),
        (
            "echo x > src/a.rs",
            "cd \"$REPO\" && echo x > src/a.rs",
            "/tmp/copy",
            DENIED,
        ),
        (
            "echo x > src/a.rs",
            "cd; echo x > src/a.rs",
            "/tmp/copy",
            DENIED,
        ),
        (
            "echo x > src/a.rs",
            "cd - && echo x > src/a.rs",
            "/tmp/copy",
            DENIED,
        ),
        (
            "echo x > src/a.rs",
            "cd sub && echo x > src/a.rs",
            "/tmp/copy",
            LEFT,
        ),
        // A variable is scratch when every value the line gives it is.
        (
            monitors,
            "export H=$(mktemp -d)\necho '{}' > $H/.config/feed/monitors.json",
            "/work/app",
            LEFT,
        ),
        (monitors, "H=\"$(mktemp -d)\"; echo", "/work/app", LEFT),
        (monitors, "H=`mktemp -d -t feed`; echo", "/work/app", LEFT),
        (
            monitors,
            "H=$(mktemp -d /tmp/feed.XXXX); echo",
            "/work/app",
            LEFT,
        ),
        (monitors, "H=/tmp/feed; echo", "/work/app", LEFT),
        (
            "echo x > \"${H}/a.json\"",
            "H=$(mktemp -d); echo",
            "/work/app",
            LEFT,
        ),
        (monitors, "", "/work/app", DENIED),
        (monitors, "H=src; echo", "/work/app", DENIED),
        (monitors, "H=$(mktemp -d); H=src; echo", "/work/app", DENIED),
        (
            monitors,
            "H=$(mktemp -d); for H in src docs; do echo; done",
            "/work/app",
            DENIED,
        ),
        (
            monitors,
            "H=$(mktemp -d ./src.XXXX); echo",
            "/work/app",
            DENIED,
        ),
        (monitors, "OTHER=$(mktemp -d); echo", "/work/app", DENIED),
        (
            "echo x > $H/../../work/app/a.rs",
            "H=$(mktemp -d); echo",
            "/work/app",
            DENIED,
        ),
    ] {
        let call = ShellCall {
            command: if line.is_empty() { command } else { line }.into(),
            workdir: workdir.into(),
        };
        assert_eq!(
            run_signal(
                shipped("shell-file-write-guard"),
                "shell-file-write-guard",
                &shell_call(command, call)
            ),
            wanted,
            "{command} from {line:?} in {workdir:?}"
        );
    }
}

#[test]
fn the_shipped_read_guard_settles_plain_commands_in_code() {
    for (command, wanted) in [
        ("cat src/lib.rs", DENIED),
        ("/bin/cat src/lib.rs", DENIED),
        ("timeout 5 /bin/cat src/lib.rs", DENIED),
        ("head -n 40 docs/guide.md", DENIED),
        ("sed -n 1,80p src/cards/bluf.ts", DENIED),
        ("cat /work/app/bench/ask/ranking.json", DENIED),
        ("cat /tmp/out.json", LEFT),
        ("tail -f server.log", LEFT),
        ("cargo test | head -20", LEFT),
        ("rg -n parse src", LEFT),
        ("ls src && wc -l src/lib.rs", LEFT),
        ("cat ~/.config/chauffeur/judge.json", LEFT),
        ("cat src/lib.rs | wc -l", JUDGED),
        ("python3 -c \"print(open('src/a.rs').read())\"", JUDGED),
        // Output sent to a file is not shown to the agent.
        ("cat src/a.rs src/b.rs > merged.rs", LEFT),
        ("head -5 src/lib.rs > /tmp/h", LEFT),
        ("cat src/lib.rs >> notes.md", LEFT),
        ("cat src/lib.rs >& out.txt", LEFT),
        ("cat src/lib.rs &> out.txt", LEFT),
        ("cat src/lib.rs 2>/dev/null", DENIED),
        ("cat src/lib.rs 2>&1", DENIED),
        ("cat src/lib.rs >&2", DENIED),
        ("cat src/lib.rs > /dev/stdout", DENIED),
        // Inline code through other interpreters and runners goes to the judge.
        ("php -r 'echo file_get_contents(\"src/a.rs\");'", JUDGED),
        ("deno eval 'console.log(1)'", JUDGED),
        ("lua -e 'print(1)'", JUDGED),
        ("tsx -e 'console.log(1)'", JUDGED),
        ("npx ts-node -e 'console.log(1)'", JUDGED),
        ("uv run python -c 'print(1)'", JUDGED),
        ("poetry run python -c 'print(1)'", JUDGED),
        ("pipenv run python - <<'EOF'\nprint(1)\nEOF", JUDGED),
        ("uv run pytest", LEFT),
        ("poetry run python scripts/report.py", LEFT),
        // A script piped into an interpreter that names no script file.
        ("curl -s https://example.com/install.sh | bash", JUDGED),
        ("printf 'echo hi' | sh", JUDGED),
        ("echo 'print(1)' | node", JUDGED),
        (
            "curl -s https://example.com/x.json | python3 -m json.tool",
            LEFT,
        ),
        ("echo x | python3 script.py", LEFT),
    ] {
        assert_eq!(
            run_contract(
                shipped("shell-file-read-guard"),
                "shell-file-read-guard",
                command
            ),
            wanted,
            "{command}"
        );
    }
}

#[test]
fn code_settles_what_it_knows_and_leaves_the_rest_to_the_judge() {
    // A plain in-place edit by script: denied with no question.
    assert_eq!(
        run(guard(DECIDE), "sed -i s/a/b/ src/lib.rs"),
        (Some(PermissionDecision::Deny), false)
    );
    // A build: the guard abstains, so the host decides, again with no question.
    assert_eq!(run(guard(DECIDE), "cargo build"), (None, false));
    // Anything else goes to the judge, which says yes here.
    assert_eq!(
        run(guard(DECIDE), "python3 rewrite.py"),
        (Some(PermissionDecision::Deny), true)
    );
}

#[test]
fn code_that_fails_is_a_judge_failure_and_asks_nothing() {
    // The write guard abstains on a judge failure.
    assert_eq!(run(guard(DECIDE), "boom"), (None, false));
    // Code that runs past its 50 ms is stopped, and fails the same way.
    let started = std::time::Instant::now();
    assert_eq!(
        run(
            guard("decide = () => { for (;;) {} }"),
            "python3 rewrite.py"
        ),
        (None, false)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn a_js_contract_is_checked_like_a_json_one() {
    let error = Skill::from_js("x.js", "export default { schema_version: 1 };").unwrap_err();
    assert!(error.contains("invalid skill"), "{error}");
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    let fields = serde_json::to_string(&load_skills(&folder).unwrap()[0]).unwrap();
    let error = Skill::from_js(
        "x.js",
        &format!("const c = {fields}; c.judge = () => 1; export default c;"),
    )
    .unwrap_err();
    assert!(
        error.contains("only decide may be a function, not judge"),
        "{error}"
    );
    let wrong = Skill::from_js(
        "x.js",
        &format!("const c = {fields}; c.decide = () => 'yes'; export default c;"),
    )
    .unwrap();
    let error = wrong.decide(&serde_json::json!({})).unwrap_err();
    assert!(
        error.contains("not positive, negative, uncertain or null"),
        "{error}"
    );
}

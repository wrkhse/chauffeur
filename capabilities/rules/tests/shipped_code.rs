//! The shipped rules that code decides alone: each case is a real shape of
//! call, and the rule must fire on it, or stay silent, without asking the
//! judge.

use std::path::Path;

use chauffeur_capability_rules::{Rules, load_dir};
use chauffeur_core::{Effect, Engine, Judging, Signal, SignalKind, Step};
use serde_json::json;

/// The labels a call delivers. Every rule here decides in code, so a
/// question to the judge fails the test.
fn delivered(tool: &str, input: &str) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rules = load_dir(&root.join("skills/rules")).unwrap();
    let mut engine = Engine::hosted(vec![Box::new(Judging::new(Rules::new(rules)))]).unwrap();
    let signal = Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::ToolResult {
            tool: tool.into(),
            ok: true,
            workspace: "/work/app".into(),
            subagent: false,
            input: input.into(),
            error: String::new(),
            user_request: String::new(),
            evidence: String::new(),
            candidates: Vec::new(),
        },
    };

    match engine.begin(&signal).unwrap() {
        Step::Done(effects) => effects
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Context { label, .. } => Some(label),
                _ => None,
            })
            .collect(),
        Step::Ask { questions, .. } => panic!(
            "{input} asked {:?}",
            questions.iter().map(|q| &q.id).collect::<Vec<_>>()
        ),
    }
}

fn shell(command: &str) -> Vec<String> {
    delivered(
        "shell",
        &json!({ "command": command, "workdir": "/work/app" }).to_string(),
    )
}

fn check(label: &str, cases: &[(&str, bool)], run: fn(&str) -> Vec<String>) {
    for (input, fires) in cases {
        let labels = run(input);
        assert_eq!(
            labels.iter().any(|found| found == label),
            *fires,
            "{input}: {labels:?}"
        );
    }
}

#[test]
fn conventional_commits_reads_the_message() {
    check(
        "Conventional commit messages",
        &[
            (r#"git add -A && git commit -m "fix bluf escaping""#, true),
            ("git commit -am 'wip stuff'", true),
            (
                r#"git commit -m "feat(rules): decide in code" -m "body""#,
                false,
            ),
            ("git commit --message='chore!: drop node 18'", false),
            (r#"git -C repo commit -q --no-verify -m "fix: x""#, false),
            (r#"git --git-dir /x commit -m "update stuff""#, true),
            (r#"git --git-dir=/x commit -m "update stuff""#, true),
            (r#"git --work-tree w commit -m "update stuff""#, true),
            (r#"git --namespace n commit -m "update stuff""#, true),
            (
                r#"git --git-dir /x --work-tree w commit -m "fix: x""#,
                false,
            ),
            // A message the shell builds cannot be read, so it never fires.
            (
                "git commit -m \"$(cat <<'EOF'\nfeat: x\n\nbody\nEOF\n)\"",
                false,
            ),
            (
                "git commit -m \"$(cat <<'EOF'\nupdate stuff\nEOF\n)\"",
                false,
            ),
            (r#"git commit -m "$MSG""#, false),
            (r#"git commit --message="$MSG""#, false),
            (r#"git commit -am "$(date)""#, false),
            ("git commit -m \"`date`\"", false),
            ("git commit --amend --no-edit", false),
            (r#"git commit -m "Merge branch 'main'""#, false),
            ("git merge main", false),
            ("git log --oneline -1", false),
        ],
        shell,
    );
    check(
        "Conventional commit messages",
        &[
            (
                r#"{"code":"await sh(\"git commit -m \\\"update stuff\\\"\")"}"#,
                true,
            ),
            (
                r#"{"code":"await sh(\"git commit -q --no-verify -m \\\"fix: x\\\"\")"}"#,
                false,
            ),
            (
                r#"{"code":"await sh(\"git commit -m \\\"$MSG\\\"\")"}"#,
                false,
            ),
        ],
        |input| delivered("execute", input),
    );
}

#[test]
fn browser_rules_fire_on_a_fetch_of_their_site_only() {
    check(
        "GitHub through a browser",
        &[
            (
                "curl -s https://api.github.com/repos/AdeptMind/hpdp/pulls/899",
                true,
            ),
            ("gh pr edit 2660 --title \"fix: spacing\"", false),
            (
                "gh api repos/AdeptMind/hpdp/actions/jobs/1/logs > ci.log",
                false,
            ),
            ("cd main && git push origin feat/x", false),
            (
                "git clone https://github.com/a/b && curl https://example.com",
                false,
            ),
        ],
        shell,
    );
    check(
        "Slack through a browser",
        &[
            (
                "curl -s -X POST https://slack.com/api/chat.postMessage -d text=hi",
                true,
            ),
            (
                "slackcli messages send --recipient-id C1 --message hi",
                false,
            ),
            ("echo slack.com", false),
        ],
        shell,
    );
    check(
        "X/Twitter through a browser",
        &[
            ("curl https://x.com/home", true),
            ("curl https://dropbox.com/s/x", false),
            ("twitter-cli post hi", false),
        ],
        shell,
    );
    check(
        "Jira through a browser",
        &[
            ("curl https://acme.atlassian.net/rest/api/2/issue/X-1", true),
            ("jira issue list", false),
        ],
        shell,
    );
    check(
        "Jira through a browser",
        &[
            (r#"{"url":"https://acme.atlassian.net/browse/X-1"}"#, true),
            (r#"{"url":"https://example.com"}"#, false),
        ],
        |input| delivered("webfetch", input),
    );
}

#[test]
fn wrangler_is_flagged_except_for_tail_and_secrets() {
    check(
        "Prefer cf over Wrangler",
        &[
            ("wrangler deploy", true),
            ("npx -y wrangler d1 list", true),
            ("pnpm dlx wrangler kv namespace list", true),
            ("wrangler tail my-worker", false),
            ("npx wrangler secret put KEY", false),
            ("cat wrangler.jsonc", false),
            ("rg wrangler src", false),
            ("cf deploy", false),
        ],
        shell,
    );
}

#[test]
fn grep_recursive_needs_a_search_of_files() {
    check(
        "Searching files through the shell",
        &[
            ("grep -rn parse .", true),
            ("rg -n 'fn main' src", true),
            ("rg TODO", true),
            ("git grep -n parse", true),
            ("timeout 30 nice -n 5 rg -n parse src", true),
            ("echo \"$(grep -rn parse src)\"", true),
            ("grep -n parse src/lib.rs", true),
            ("cargo test 2>&1 | rg FAILED", false),
            ("ps aux | grep node", false),
            ("rg --files src", false),
            ("rg -q pattern src && echo yes", false),
            ("grep -c error server.log", false),
            ("grep error server.log", false),
        ],
        shell,
    );
}

#[test]
fn cat_to_read_needs_a_project_file_shown() {
    check(
        "Reading files through the shell",
        &[
            ("cat src/cards/bluf.ts", true),
            ("sed -n 1,80p src/cards/bluf.ts", true),
            ("head -40 docs/guide.md | cut -c1-80", true),
            ("cat /work/app/bench/ask/ranking.json", true),
            ("cat /tmp/out.json", false),
            ("cat src/lib.rs | wc -l", false),
            ("cat src/a.rs > src/b.rs", false),
            ("cargo test | head -20", false),
            ("tail -f server.log", false),
            ("sed -i s/a/b/ src/lib.rs", false),
            ("cat src/a.rs >& out.txt", false),
            ("cat src/a.rs &> out.txt", false),
            ("cat src/a.rs >> out.txt", false),
            ("cat src/a.rs 2>/dev/null", true),
            ("cat src/a.rs 2>&1", true),
            ("cat src/a.rs >&2", true),
        ],
        shell,
    );
}

#[test]
fn hand_rolled_patch_needs_a_project_file_written() {
    check(
        "Hand-rolled patch scripts",
        &[
            ("sed -i '' 's/a/b/' src/lib.rs", true),
            ("perl -pi -e 's/a/b/' Cargo.toml", true),
            ("echo x >> .gitignore", true),
            ("cat > src/new.rs <<'EOF'\nfn main() {}\nEOF", true),
            ("cargo test > /tmp/out.txt 2>&1", false),
            ("git diff > fix.patch", false),
            ("cargo build 2>&1 | tee build-output.txt", false),
            ("echo hi > /dev/null", false),
            ("echo x >& src/lib.rs", true),
            ("cargo test >& /tmp/out.txt", false),
            ("cargo test 2>&1", false),
            // Only a log or result by its whole name is output.
            ("echo x >> CHANGELOG.md", true),
            ("echo x > src/login.ts", true),
            ("echo x > src/dialog.tsx", true),
            ("echo x > catalog.json", true),
            ("echo x > src/results.rs", true),
            ("echo x > output.rs", true),
            ("echo x > src/log/mod.rs", true),
            ("echo x > src/output/writer.rs", true),
            ("echo x > /work/app/src/results/a.rs", true),
            ("echo x > logs/x.txt", false),
            ("echo x > output/build.txt", false),
            ("echo x > /work/app/logs/x.txt", false),
            ("perl -Ilib script.pl src/lib.rs", false),
            ("perl -MList::Util script.pl src/lib.rs", false),
            ("perl -0pi -e 's/a/b/' src/lib.rs", true),
            ("sed -Ei s/a/b/ src/lib.rs", true),
            (
                "perl -e 'exec @ARGV' qemu-system-aarch64 -initrd boot/initrd.gz",
                false,
            ),
            ("H=$(mktemp -d); echo x > $H/a.json", false),
            ("H=src; echo x > $H/a.json", true),
            ("echo x > results.json", false),
            ("echo x > output.txt", false),
            ("echo x > logs/run.md", false),
            ("echo x > output/report.md", false),
            ("echo x > ci-result.json", false),
            ("echo x > server.log", false),
        ],
        shell,
    );
}

#[test]
fn docs_before_source_asks_only_about_dependency_paths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rules = load_dir(&root.join("skills/rules")).unwrap();
    let ask = |input: &str| {
        let mut engine =
            Engine::hosted(vec![Box::new(Judging::new(Rules::new(rules.clone())))]).unwrap();
        let signal = Signal {
            agent_id: "ses".into(),
            at: 1,
            kind: SignalKind::ToolResult {
                tool: "grep".into(),
                ok: true,
                workspace: "/work/app".into(),
                subagent: false,
                input: input.into(),
                error: String::new(),
                user_request: String::new(),
                evidence: String::new(),
                candidates: Vec::new(),
            },
        };
        match engine.begin(&signal).unwrap() {
            Step::Ask { questions, .. } => questions
                .iter()
                .any(|q| q.id.starts_with("rules/docs-before-source/")),
            Step::Done(_) => false,
        }
    };
    assert!(ask(
        r#"{"pattern":"CacheHint","path":"/p/node_modules/@opencode/ai/dist"}"#
    ));
    assert!(!ask(r#"{"pattern":"CacheHint","path":"/work/app/src"}"#));
}

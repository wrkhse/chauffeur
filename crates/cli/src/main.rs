//! Chauffeur CLI. All behavior goes through the daemon protocol.

mod audit;
mod discover;
mod setup;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::ExitCode;
use std::{fs::File, io::Read};

use chauffeur_capability_permission::load_skill;
use chauffeur_core::{DEFAULT_DAEMON_URL, DaemonClient, Signal};
use chauffeur_daemon::{DEFAULT_PORT, DaemonOptions};

/// Matches the daemon's RPC body cap.
const MAX_SIGNAL_BYTES: usize = 128 * 1024;

#[tokio::main]
async fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chauffeur: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Vec<String>) -> Result<(), String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err(usage());
    };

    match command {
        "daemon" => run_daemon(&args[1..]).await,
        "mcp" => chauffeur_mcp::run_stdio(client()?).await,
        "skill" => skill(&args[1..]).await,
        "signal" => signal(&args[1..]).await,
        "health" => client()?.health().await,
        "skills" => {
            let catalog = client()?.skills().await?;
            let encoded =
                serde_json::to_string_pretty(&catalog).map_err(|error| error.to_string())?;

            println!("{encoded}");

            Ok(())
        }
        "audit" => audit(&args[1..]),
        "setup" => setup::run(&args[1..]),
        "--version" | "version" => {
            println!("chauffeur {}", chauffeur_daemon::VERSION);

            Ok(())
        }
        _ => Err(usage()),
    }
}

async fn run_daemon(args: &[String]) -> Result<(), String> {
    let port = option(args, "--port").map_or(Ok(DEFAULT_PORT), |value| {
        value.parse::<u16>().map_err(|error| error.to_string())
    })?;
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let options = DaemonOptions::from_env(address)?;

    chauffeur_daemon::serve(options).await
}

fn audit(args: &[String]) -> Result<(), String> {
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT);
    let path = DaemonOptions::from_env(address)?
        .audit_file
        .ok_or("the daemon keeps no audit log")?;

    audit::run(args, &path)
}

async fn skill(args: &[String]) -> Result<(), String> {
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("discover"), _) => discover::discover(&args[1..]).await,
        (Some("approve"), _) => discover::approve_skill(&args[1..]).await,
        (Some("accept"), Some(id)) => {
            let accepted = client()?.accept_skill(id).await?;

            println!(
                "Accepted {} from source {} at revision {}; agents see this version now.",
                accepted.id, accepted.source_id, accepted.revision
            );

            Ok(())
        }
        (Some("validate"), Some(path)) => validate_skill(path),
        (Some("validate-project"), Some(path)) => {
            for rule in chauffeur_capability_rules::load_project(path)? {
                print_rule(&rule);
            }

            Ok(())
        }
        _ => Err(format!(
            "usage: chauffeur skill validate PATH | validate-project WORKSPACE | discover WORDS... [--limit N] [--json] | approve {} | accept SKILL",
            discover::APPROVE_USAGE
        )),
    }
}

fn print_rule(rule: &chauffeur_capability_rules::Rule) {
    println!(
        "{}: on {:?}, {} judgment step(s)",
        rule.id,
        rule.on,
        rule.steps.len()
    );
}

/// Validate a permission contract, rule or rulebook, and print what
/// was accepted.
fn validate_skill(path: &str) -> Result<(), String> {
    let bytes = read_bounded(path, MAX_SIGNAL_BYTES)?;

    if Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "js")
    {
        let name = Path::new(path)
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let source = String::from_utf8(bytes).map_err(|error| format!("{path}: {error}"))?;
        let script = chauffeur_script::Script::load(&name, &source)?;

        // A rule names its trigger; anything else is a permission contract.
        if script.data().get("on").is_some() {
            let rule = chauffeur_capability_rules::Rule::from_js(&name, &source)
                .map_err(|error| format!("{path}: {error}"))?;

            print_rule(&rule);

            return Ok(());
        }
    } else {
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|error| format!("{path}: {error}"))?;

        if value.get("rules").is_some() {
            let book = chauffeur_capability_rules::Rulebook::from_json(&bytes)
                .map_err(|error| format!("{path}: {error}"))?;
            println!("{}: {} rule(s)", book.id, book.rules.len());
            for rule in &book.rules {
                print_rule(rule);
            }
            return Ok(());
        }

        if value.get("on").is_some() {
            let rule = chauffeur_capability_rules::Rule::from_json(&bytes)
                .map_err(|error| format!("{path}: {error}"))?;

            print_rule(&rule);

            return Ok(());
        }
    }

    let skill = load_skill(Path::new(path))?;
    let encoded = serde_json::to_string_pretty(&skill).map_err(|error| error.to_string())?;

    println!("{encoded}");

    Ok(())
}

/// Send one signal from a JSON file and print the effects it produced.
async fn signal(args: &[String]) -> Result<(), String> {
    let path = option(args, "--file").ok_or("signal needs --file PATH")?;
    // The host's wait, as a host sends it, so the daemon answers within it.
    let deadline_ms = option(args, "--deadline-ms")
        .map(|value| {
            value
                .parse::<u64>()
                .map_err(|_| format!("--deadline-ms must be milliseconds, not {value}"))
        })
        .transpose()?;
    let bytes = read_bounded(path, MAX_SIGNAL_BYTES)?;
    let signal: Signal =
        serde_json::from_slice(&bytes).map_err(|error| format!("decode signal: {error}"))?;
    let effects = client()?.signal_with_deadline(signal, deadline_ms).await?;
    let encoded = serde_json::to_string_pretty(&effects).map_err(|error| error.to_string())?;

    println!("{encoded}");

    Ok(())
}

fn read_bounded(path: &str, limit: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("read {path}: {error}"))?;
    let cap = u64::try_from(limit.saturating_add(1)).map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(limit.min(8_192));

    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read {path}: {error}"))?;

    if bytes.len() > limit {
        return Err(format!("{path} exceeds {limit} bytes"));
    }

    Ok(bytes)
}

pub(crate) fn client() -> Result<DaemonClient, String> {
    let url = std::env::var("CHAUFFEUR_DAEMON_URL").unwrap_or_else(|_| DEFAULT_DAEMON_URL.into());
    let token = std::env::var("CHAUFFEUR_DAEMON_TOKEN").ok();

    DaemonClient::new(url, token)
}

pub(crate) fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair.first().is_some_and(|argument| argument == name))
        .and_then(|pair| pair.get(1))
        .map(String::as_str)
}

fn usage() -> String {
    "usage: chauffeur daemon [--port PORT] | mcp | health | skills | audit [N] [--brief] [--follow] | skill validate PATH | skill discover WORDS... | skill approve OWNER/REPOSITORY[/SKILL] | signal --file PATH [--deadline-ms MS] | setup opencode [--service] [--force] [--dry-run] | --version".into()
}

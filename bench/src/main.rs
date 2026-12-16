//! Entry point: parse the command line and dispatch.

use std::path::Path;
use std::process::ExitCode;

use chauffeur_bench::cli::{self, Command};
use chauffeur_bench::inputs::{self, Setup, Task};
use chauffeur_bench::{harbor, harbor_run, judges, report, runner, session, verify, which};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    match cli::parse(&args).and_then(|cli| dispatch(&cli.root, cli.command)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("chauffeur-bench: {error}");

            ExitCode::FAILURE
        }
    }
}

fn dispatch(root: &Path, command: Command) -> Result<ExitCode, String> {
    let root = root
        .canonicalize()
        .map_err(|error| format!("resolve {}: {error}", root.display()))?;

    match command {
        Command::Help => {
            println!("{}", cli::USAGE);

            Ok(ExitCode::SUCCESS)
        }
        Command::List => list(&root).map(|()| ExitCode::SUCCESS),
        Command::Verify {
            tasks,
            harbor,
            parallel,
        } => run_verify(&root, tasks.as_deref(), harbor.as_deref(), parallel),
        Command::Export { tasks, out } => {
            let tasks = inputs::select(
                &inputs::load_tasks(&root)?,
                tasks.as_deref(),
                |task: &Task| &task.id,
                "task",
            )?;
            harbor::export(&tasks, &out)?;
            println!("{} Harbor tasks in {}", tasks.len(), out.display());

            Ok(ExitCode::SUCCESS)
        }
        Command::Run(options) => runner::run(&root, &options).map(|()| ExitCode::SUCCESS),
        Command::HarborRun(mut options) => {
            let dry_run = options.dry_run;
            if !dry_run {
                options.harbor = which::resolve(&options.harbor)?.display().to_string();
            }
            let path = harbor_run::run(&root, &options)?;
            if !dry_run {
                println!("{}", path.display());
            }

            Ok(ExitCode::SUCCESS)
        }
        Command::HarborReport {
            dir,
            compare,
            prices,
        } => print_path(harbor_run::report(
            &dir,
            compare.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            prices,
        )?),
        Command::Prompt(options) => {
            print!("{}", runner::prompt(&root, &options)?);

            Ok(ExitCode::SUCCESS)
        }
        Command::Report { dir } => {
            let path = report::write(&dir)?;
            println!("{}", path.display());

            Ok(ExitCode::SUCCESS)
        }
        Command::Clean { dir, opencode } => {
            let removed = session::remove_all(&dir, &which::resolve(&opencode)?)?;
            println!("removed {removed} sessions; OpenCode keeps their projects");

            Ok(ExitCode::SUCCESS)
        }
        Command::Judges(options) => print_path(judges::run(&options)?),
        Command::JudgesReport { dir, labels } => {
            print_path(judges::report(&dir, labels.as_deref())?)
        }
    }
}

fn print_path(path: std::path::PathBuf) -> Result<ExitCode, String> {
    println!("{}", path.display());

    Ok(ExitCode::SUCCESS)
}

fn list(root: &Path) -> Result<(), String> {
    let tasks = inputs::load_tasks(root)?;
    let variants = inputs::load_variants(root)?;

    println!("tasks:");
    for task in &tasks {
        println!(
            "  {:<28} {}s  {}",
            task.id,
            task.spec.timeout_seconds,
            task.spec.tags.join(", ")
        );
    }
    println!("variants:");
    for variant in &variants {
        let setup = match &variant.setup {
            Setup::Base => "plain OpenCode".to_string(),
            Setup::Chauffeur { disable } if disable.is_empty() => "Chauffeur".to_string(),
            Setup::Chauffeur { disable } => format!("Chauffeur without {}", disable.join(", ")),
        };
        println!("  {:<28} {setup}", variant.id);
    }

    Ok(())
}

fn run_verify(
    root: &Path,
    wanted: Option<&[String]>,
    harbor: Option<&str>,
    parallel: usize,
) -> Result<ExitCode, String> {
    let tasks = inputs::select(
        &inputs::load_tasks(root)?,
        wanted,
        |task: &Task| &task.id,
        "task",
    )?;
    let scratch =
        std::env::temp_dir().join(format!("chauffeur-bench-verify-{}", std::process::id()));
    let verdicts = match harbor {
        Some(bin) => harbor::verify(
            &tasks,
            &scratch,
            &which::resolve(bin)?.display().to_string(),
            parallel,
        )?,
        None => verify::verify(&tasks, &scratch),
    };

    print!("{}", verify::render(&verdicts));
    println!("\nworking copies and logs: {}", scratch.display());

    if verdicts.iter().all(verify::Verdict::ok) {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

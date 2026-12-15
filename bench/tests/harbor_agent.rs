//! The Harbor agent's environment rules, run with plain `python3`.

use std::path::Path;
use std::process::Command;

#[test]
fn the_harbor_agents_environment_tests_pass() {
    let harbor = Path::new(env!("CARGO_MANIFEST_DIR")).join("harbor");
    let output = Command::new("python3")
        .args(["-m", "unittest", "-q"])
        .current_dir(&harbor)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("python3 runs");

    let report = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{report}");
    // A discovery change that finds nothing would also succeed.
    let ran: usize = report
        .split_once("Ran ")
        .and_then(|(_, rest)| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    assert!(ran > 0, "no tests ran: {report}");
}

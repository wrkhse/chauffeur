"""The trial daemon's environment, kept apart from Harbor so it tests alone."""

import json
import re
from collections.abc import Mapping

# The judges' credentials, read from Harbor's own environment.
JUDGE_ENV = ("TYPESAFE_", "SUBQ_", "FASTINO_")
# Besides CHAUFFEUR_* settings, the only names a variant may set.
RUST_ENV = ("RUST_LOG", "RUST_BACKTRACE")
NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def parse_daemon_env(raw: str | Mapping[str, object] | None) -> dict[str, str]:
    """A variant's extra daemon environment. Only Chauffeur's own settings and
    Rust's logging pass: a loader or interpreter variable (LD_PRELOAD, PATH,
    NODE_OPTIONS) could run a variant's code in the daemon, which holds the
    judges' credentials. Names go into a shell assignment unquoted, so only
    plain names pass; a judge credential comes only from Harbor's own
    environment. Values are strings, numbers or booleans."""
    if isinstance(raw, str):
        env = json.loads(raw) if raw.strip() else {}
    else:
        env = dict(raw or {})
    if not isinstance(env, dict):
        raise ValueError("daemon_env must be a JSON object")
    for name, value in env.items():
        if not isinstance(name, str) or not NAME.fullmatch(name):
            raise ValueError(f"daemon_env: {name!r} is not an environment variable name")
        if name.startswith(JUDGE_ENV):
            raise ValueError(f"daemon_env: {name} is a judge credential; set it in Harbor's environment")
        if not (name.startswith("CHAUFFEUR_") or name in RUST_ENV):
            raise ValueError(f"daemon_env: {name} is not a Chauffeur setting (CHAUFFEUR_*) or {', '.join(RUST_ENV)}")
        if isinstance(value, (dict, list)) or value is None:
            raise ValueError(f"daemon_env: {name} must be a string, number or boolean")
    # JSON's spelling, so a boolean reads as true or false, not Python's True.
    return {name: value if isinstance(value, str) else json.dumps(value) for name, value in env.items()}


def daemon_env(variant: Mapping[str, str], fixed: Mapping[str, str]) -> dict[str, str]:
    """The variant's settings, then the fixed ones, which win: the folders the
    trial collects, the capabilities left out (the agent's disable option)
    and sourcefed staying off are not the variant's to change, through
    daemon_env or --ae."""
    return {**variant, **fixed}


def forwarded_env(host: Mapping[str, str], extra: Mapping[str, str]) -> dict[str, str]:
    """The judges' credentials from Harbor's own environment, so no secret goes
    on a command line, plus Chauffeur settings from the agent's env (--ae). A
    judge credential given with --ae is ignored."""
    judges = {name: value for name, value in host.items() if name.startswith(JUDGE_ENV)}
    settings = {name: value for name, value in extra.items() if name.startswith("CHAUFFEUR_")}
    return {**judges, **settings}

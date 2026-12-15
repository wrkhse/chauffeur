"""The trial daemon's environment, kept apart from Harbor so it tests alone."""

import json
import re
from collections.abc import Mapping

# The judges' credentials, read from Harbor's own environment.
JUDGE_ENV = ("TYPESAFE_", "SUBQ_", "FASTINO_")
NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def parse_daemon_env(raw: str | Mapping[str, object] | None) -> dict[str, str]:
    """A variant's extra daemon environment. Names go into a shell assignment
    unquoted, so only plain names pass; a judge credential comes only from
    Harbor's own environment, so a variant cannot set one."""
    env = json.loads(raw) if isinstance(raw, str) else dict(raw or {})
    if not isinstance(env, dict):
        raise ValueError("daemon_env must be a JSON object")
    for name in env:
        if not isinstance(name, str) or not NAME.fullmatch(name):
            raise ValueError(f"daemon_env: {name!r} is not an environment variable name")
        if name.startswith(JUDGE_ENV):
            raise ValueError(f"daemon_env: {name} is a judge credential; set it in Harbor's environment")
    return {name: str(value) for name, value in env.items()}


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

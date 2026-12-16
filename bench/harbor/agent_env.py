"""The trial daemon's environment, kept apart from Harbor so it tests alone."""

import json
import re
import shlex
from collections.abc import Mapping

# The judges' credentials, read from Harbor's own environment.
JUDGE_ENV = ("GEMINI_", "TYPESAFE_", "SUBQ_", "FASTINO_")
# The Chauffeur settings a variant may turn: each picks a judge, a ranking or a
# switch. Paths, URLs, the daemon token and sourcefed are the trial's own.
SETTINGS = tuple(
    f"CHAUFFEUR_{name}"
    for name in (
        "JUDGE",
        "JUDGE_FALLBACK",
        "JUDGE_ESCALATE",
        "JUDGE_ESCALATE_BELOW",
        "JUDGE_REVIEW",
        "RANKING",
        "EMBEDDINGS",
        "IDLE_STEERING",
    )
)
# Besides those, the only names a variant may set.
RUST_ENV = ("RUST_LOG", "RUST_BACKTRACE")
# The npm installed beside Node, not the first on PATH: a task may stub npm out
# (project-package-manager does, to test the agent's choice of tool). It is
# looked for next to node's folder (Node's images, Homebrew), then next to
# where a linked node leads.
NPM = (
    'node "$(d=$(dirname "$(command -v node)"); '
    'for f in "$d/../lib/node_modules/npm/bin/npm-cli.js" '
    '"$(dirname "$(readlink -f "$d/node")")/../lib/node_modules/npm/bin/npm-cli.js"; '
    'do [ -f "$f" ] && echo "$f" && break; done)"'
)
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
        if name not in SETTINGS and name not in RUST_ENV:
            raise ValueError(f"daemon_env: {name} is not one of {', '.join(SETTINGS + RUST_ENV)}")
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
    on a command line, plus the allowed Chauffeur settings from the agent's env
    (--ae). A judge credential or any other name given with --ae is ignored."""
    judges = {name: value for name, value in host.items() if name.startswith(JUDGE_ENV)}
    settings = {name: value for name, value in extra.items() if name in SETTINGS}
    return {**judges, **settings}


def unpack_command(tarball: str, prefix: str) -> str:
    """Shell that unpacks the release tarball into prefix, as root, after
    checking it holds only plain files and folders inside prefix: no absolute
    or .. paths, no links, no setuid or setgid bits. Each listing is written
    out first, so a tar that fails to read the tarball fails the check, not
    a grep that then finds nothing."""
    t = shlex.quote(tarball)
    p = shlex.quote(prefix)
    names = shlex.quote(f"{tarball}.names")
    modes = shlex.quote(f"{tarball}.modes")
    return (
        f"tar -tzf {t} > {names} && tar -tvzf {t} > {modes} || "
        "{ echo 'chauffeur tarball could not be read' >&2; exit 1; }; "
        f"if grep -qE '^/|(^|/)[.][.](/|$)' {names} "
        f"|| grep -qvE '^[-d]' {modes} "
        f"|| grep -qE '^.{{3}}[sS]|^.{{6}}[sS]' {modes}; then "
        "echo 'chauffeur tarball holds an unsafe entry' >&2; exit 1; fi; "
        f"rm -f {names} {modes} && mkdir -p {p} "
        f"&& tar -xzf {t} --no-same-owner --no-same-permissions -C {p} && rm {t}"
    )

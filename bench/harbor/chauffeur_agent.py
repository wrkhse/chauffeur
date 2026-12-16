"""OpenCode V2 with Chauffeur, as a Harbor agent.

    harbor run -p TASKS --agent-import-path chauffeur_agent:ChauffeurOpenCode \
      -m openai/gpt-6-luna --ak tarball=DIST/chauffeur-0.1.0-linux-arm64.tar.gz

Each trial unpacks the release tarball (bench/harbor/build.sh) in the
container, starts its daemon with the variant's settings, and loads the plugin
bundle from OpenCode's config folder; the agent then runs as Harbor's
`opencode-v2`. Without `tarball` it is plain OpenCode V2, the `off` variant.
The daemon keeps its state, audit log included, under /logs/agent/chauffeur,
so Harbor copies it out with the trial.

Agent kwargs (`--ak`):
  tarball   host path of the release tarball; omit for plain OpenCode
  disable   comma-separated capabilities to leave out (CHAUFFEUR_DISABLE)
  chauffeur_config  host folder of Chauffeur config overrides for this variant
  daemon_env        JSON object of extra environment for the daemon: CHAUFFEUR_*
                    settings, RUST_LOG and RUST_BACKTRACE only, such as
                    {"RUST_LOG": "debug"}
"""

import os
import shlex
from pathlib import Path
from typing import Any, override

from pydantic import Field

from harbor.agents.installed.opencode_v2 import OpenCodeV2, OpenCodeV2Options
from harbor.environments.base import BaseEnvironment

from agent_env import daemon_env, forwarded_env, parse_daemon_env

PREFIX = "/opt/chauffeur"
PORT = 47100
URL = f"http://127.0.0.1:{PORT}"
# The plugin's package and lockfile: its runtime dependencies install from
# them exactly, so a bump there reaches the trials.
PLUGIN_PACKAGE = Path(__file__).resolve().parents[2] / "adapters" / "opencode"
PLUGIN_UPLOAD = "/tmp/chauffeur-plugin"
# The npm that ships with Node, not the first on PATH: a task may stub npm out
# (project-package-manager does, to test the agent's choice of tool).
NPM = (
    'node "$(dirname "$(readlink -f "$(command -v node)")")'
    '/../lib/node_modules/npm/bin/npm-cli.js"'
)
HEALTH_WAIT_SECONDS = 30


class ChauffeurOpenCodeOptions(OpenCodeV2Options):
    tarball: str | None = Field(default=None, description="Host path of the Chauffeur release tarball; omit for plain OpenCode.")
    disable: str = Field(default="", description="Capabilities to leave out, comma-separated.")
    chauffeur_config: str | None = Field(default=None, description="Host folder of Chauffeur config overrides.")
    daemon_env: str | dict[str, str] | None = Field(default=None, description="Extra daemon environment, as a JSON object.")


class ChauffeurOpenCode(OpenCodeV2):
    options_model = ChauffeurOpenCodeOptions
    options: ChauffeurOpenCodeOptions

    def __init__(self, *args: Any, **kwargs: Any):
        super().__init__(*args, **kwargs)
        options = self.options
        self._tarball = Path(options.tarball).expanduser().resolve() if options.tarball else None
        self._disable = options.disable
        self._overrides = Path(options.chauffeur_config).expanduser().resolve() if options.chauffeur_config else None
        self._daemon_env = parse_daemon_env(options.daemon_env)

    @staticmethod
    @override
    def name() -> str:
        return "chauffeur-opencode"

    @property
    def _state_dir(self) -> str:
        return (self.environment_logs_dir / "chauffeur").as_posix()

    @override
    async def configure(self, environment: BaseEnvironment) -> None:
        await super().configure(environment)
        if self._tarball is None:
            return

        await environment.upload_file(self._tarball, "/tmp/chauffeur.tar.gz")
        await self.exec_as_root(environment, command=f"mkdir -p {PLUGIN_UPLOAD} && chmod 755 {PLUGIN_UPLOAD}")
        for name in ("package.json", "package-lock.json"):
            await environment.upload_file(PLUGIN_PACKAGE / name, f"{PLUGIN_UPLOAD}/{name}")
        await self.exec_as_root(
            environment,
            # Extracted as root, so only plain files and folders inside PREFIX:
            # no absolute or .. paths, no links, no setuid or setgid bits.
            command=(
                "t=/tmp/chauffeur.tar.gz; "
                "if tar -tzf $t | grep -qE '^/|(^|/)[.][.](/|$)' "
                "|| tar -tvzf $t | grep -qvE '^[-d]' "
                "|| tar -tvzf $t | grep -qE '^.{3}[sS]|^.{6}[sS]'; then "
                "echo 'chauffeur tarball holds an unsafe entry' >&2; exit 1; fi; "
                f"mkdir -p {PREFIX} && tar -xzf $t --no-same-owner --no-same-permissions -C {PREFIX} && rm $t"
            ),
        )
        config_dir = "/tmp/chauffeur-config"
        await self.exec_as_agent(environment, command=f"mkdir -p {config_dir} {shlex.quote(self._state_dir)}")
        if self._overrides is not None:
            await environment.upload_dir(self._overrides, config_dir)

        env = daemon_env(
            self._daemon_env,
            {
                "CHAUFFEUR_STATE_DIR": self._state_dir,
                "CHAUFFEUR_CONFIG_DIR": config_dir,
                "CHAUFFEUR_SKILLS_DIR": f"{PREFIX}/share/chauffeur/skills",
                "CHAUFFEUR_DISABLE": self._disable,
                "CHAUFFEUR_SOURCEFED": "off",
            },
        )
        assignments = " ".join(f"{name}={shlex.quote(value)}" for name, value in env.items())
        log = shlex.quote(f"{self._state_dir}/daemon.log")
        await self.exec_as_agent(
            environment,
            command=(
                f"{assignments} setsid nohup {PREFIX}/bin/chauffeur daemon --port {PORT} "
                f"> {log} 2>&1 < /dev/null & "
                # A deadline, not a count: each probe may take up to a second.
                f"end=$(( $(date +%s) + {HEALTH_WAIT_SECONDS} )); "
                f"while [ $(date +%s) -lt $end ]; do "
                f"node -e \"fetch('{URL}/rpc',{{method:'POST',headers:{{'content-type':'application/json'}},"
                f"body:JSON.stringify({{id:1,method:'health',params:{{}}}}),signal:AbortSignal.timeout(1000)}})"
                f".then(r=>process.exit(r.ok?0:1),()=>process.exit(1))\" && exit 0; sleep 0.2; done; "
                f"cat {log}; exit 1"
            ),
            env=forwarded_env(os.environ, self._extra_env),
        )

    @override
    def _runtime_env(self) -> dict[str, str]:
        env = super()._runtime_env()
        if self._tarball is not None:
            env["CHAUFFEUR_DAEMON_URL"] = URL
            env["CHAUFFEUR_DISABLE"] = self._disable
        return env

    @override
    def _build_register_config_command(self) -> str:
        command = super()._build_register_config_command()
        if self._tarball is None:
            return command
        folder = shlex.quote(self._config_directory.as_posix())
        return (
            f"{command} && mkdir -p {folder}/plugins "
            f"&& ln -sf {PREFIX}/share/chauffeur/dist/index.mjs {folder}/plugins/chauffeur.js "
            f"&& cp {PLUGIN_UPLOAD}/package.json {PLUGIN_UPLOAD}/package-lock.json {folder}/ "
            f"&& (cd {folder} && {NPM} ci --omit=dev --ignore-scripts --silent --no-audit --no-fund)"
        )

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
  daemon_env        JSON object of extra environment for the daemon, such as
                    {"CHAUFFEUR_SKILL_PICK": "top3"}
"""

import json
import os
import re
import shlex
from pathlib import Path
from typing import Any, override

from pydantic import Field

from harbor.agents.installed.opencode_v2 import OpenCodeV2, OpenCodeV2Options
from harbor.environments.base import BaseEnvironment

PREFIX = "/opt/chauffeur"
PORT = 47100
URL = f"http://127.0.0.1:{PORT}"
# The plugin's package and lockfile: its runtime dependencies install from
# them exactly, so a bump there reaches the trials.
PLUGIN_PACKAGE = Path(__file__).resolve().parents[2] / "adapters" / "opencode"
PLUGIN_UPLOAD = "/tmp/chauffeur-plugin"
HEALTH_WAIT_SECONDS = 30
# The judges' credentials, read from Harbor's own environment.
JUDGE_ENV = ("TYPESAFE_", "SUBQ_", "FASTINO_")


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
        raw = options.daemon_env
        self._daemon_env = json.loads(raw) if isinstance(raw, str) else dict(raw or {})
        # Names go into a shell assignment unquoted, so only plain names pass.
        for name in self._daemon_env:
            if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
                raise ValueError(f"daemon_env: {name!r} is not an environment variable name")
        self._daemon_env = {name: str(value) for name, value in self._daemon_env.items()}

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
            command=f"mkdir -p {PREFIX} && tar -xzf /tmp/chauffeur.tar.gz -C {PREFIX} && rm /tmp/chauffeur.tar.gz",
        )
        config_dir = "/tmp/chauffeur-config"
        await self.exec_as_agent(environment, command=f"mkdir -p {config_dir} {shlex.quote(self._state_dir)}")
        if self._overrides is not None:
            await environment.upload_dir(self._overrides, config_dir)

        # The variant's own settings first: the folders the trial collects and
        # sourcefed staying off are not the variant's to change.
        daemon_env = {
            **self._daemon_env,
            "CHAUFFEUR_STATE_DIR": self._state_dir,
            "CHAUFFEUR_CONFIG_DIR": config_dir,
            "CHAUFFEUR_SKILLS_DIR": f"{PREFIX}/share/chauffeur/skills",
            "CHAUFFEUR_DISABLE": self._disable,
            "CHAUFFEUR_SOURCEFED": "off",
        }
        assignments = " ".join(f"{name}={shlex.quote(value)}" for name, value in daemon_env.items())
        log = shlex.quote(f"{self._state_dir}/daemon.log")
        await self.exec_as_agent(
            environment,
            command=(
                f"{assignments} setsid nohup {PREFIX}/bin/chauffeur daemon --port {PORT} "
                f"> {log} 2>&1 < /dev/null & "
                f"for _ in $(seq {HEALTH_WAIT_SECONDS * 5}); do "
                f"node -e \"fetch('{URL}/rpc',{{method:'POST',headers:{{'content-type':'application/json'}},"
                f"body:JSON.stringify({{id:1,method:'health',params:{{}}}}),signal:AbortSignal.timeout(1000)}})"
                f".then(r=>process.exit(r.ok?0:1),()=>process.exit(1))\" && exit 0; sleep 0.2; done; "
                f"cat {log}; exit 1"
            ),
            env=self._forwarded_env(),
        )

    def _forwarded_env(self) -> dict[str, str]:
        """The judges' credentials from Harbor's own environment, so no secret
        goes on a command line, then judge and Chauffeur settings from the
        agent's env (--ae), which win."""
        host = {name: value for name, value in os.environ.items() if name.startswith(JUDGE_ENV)}
        extra = {name: value for name, value in self._extra_env.items() if name.startswith((*JUDGE_ENV, "CHAUFFEUR_"))}
        return {**host, **extra}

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
            f"&& (cd {folder} && npm ci --omit=dev --ignore-scripts --silent --no-audit --no-fund)"
        )

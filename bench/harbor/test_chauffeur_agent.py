"""Agent lifecycle tests; require the installed Harbor Python environment."""

import importlib.util
import unittest
from pathlib import Path, PurePosixPath
from unittest.mock import AsyncMock, patch


if importlib.util.find_spec("harbor"):
    from chauffeur_agent import ChauffeurOpenCode, NPM, PLUGIN_UPLOAD
    from harbor.agents.installed.opencode_v2 import OpenCodeV2


@unittest.skipUnless(importlib.util.find_spec("harbor"), "needs Harbor")
class PluginSetup(unittest.IsolatedAsyncioTestCase):
    def agent(self, tarball):
        agent = ChauffeurOpenCode.__new__(ChauffeurOpenCode)
        agent._tarball = Path("/release.tar.gz") if tarball else None
        agent._overrides = None
        agent._daemon_env = {}
        agent._disable = ""
        agent._extra_env = {}
        agent.environment_logs_dir = PurePosixPath("/logs/agent")
        agent.exec_as_root = AsyncMock()
        agent.exec_as_agent = AsyncMock()
        return agent

    async def test_dependencies_install_during_setup_not_registration(self):
        agent = self.agent(True)
        environment = AsyncMock()
        with patch.object(OpenCodeV2, "configure", new_callable=AsyncMock), patch.object(
            OpenCodeV2, "_build_register_config_command", return_value="register"
        ):
            await agent.configure(environment)
            register = agent._build_register_config_command()

        commands = [call.kwargs["command"] for call in agent.exec_as_agent.await_args_list]
        installs = [command for command in commands if f"{NPM} ci " in command]
        self.assertEqual(len(installs), 1)
        folder = "/logs/agent/opencode-v2/xdg-config/opencode"
        self.assertIn(f"mkdir -p {folder}", installs[0])
        self.assertIn(f"cp {PLUGIN_UPLOAD}/package.json {PLUGIN_UPLOAD}/package-lock.json {folder}/", installs[0])
        self.assertIn(f"cd {folder} && {NPM} ci --omit=dev --ignore-scripts --silent --no-audit --no-fund", installs[0])
        self.assertNotIn(f"{NPM} ci", register)
        self.assertIn(f"{folder}/plugins/chauffeur.js", register)

    async def test_plain_opencode_does_not_install_plugin(self):
        agent = self.agent(False)
        environment = AsyncMock()
        with patch.object(OpenCodeV2, "configure", new_callable=AsyncMock), patch.object(
            OpenCodeV2, "_build_register_config_command", return_value="register"
        ):
            await agent.configure(environment)
            self.assertEqual(agent._build_register_config_command(), "register")
        agent.exec_as_agent.assert_not_awaited()
        environment.upload_file.assert_not_awaited()

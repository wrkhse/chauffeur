"""python3 -m unittest, from bench/harbor; needs no Harbor."""

import io
import os
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

from agent_env import NPM, daemon_env, forwarded_env, parse_daemon_env, unpack_command


class DaemonEnv(unittest.TestCase):
    def test_plain_names_pass_and_values_become_strings(self):
        self.assertEqual(
            parse_daemon_env('{"RUST_LOG": "debug", "CHAUFFEUR_JUDGE_ESCALATE_BELOW": 3, "CHAUFFEUR_IDLE_STEERING": true}'),
            {"RUST_LOG": "debug", "CHAUFFEUR_JUDGE_ESCALATE_BELOW": "3", "CHAUFFEUR_IDLE_STEERING": "true"},
        )
        self.assertEqual(parse_daemon_env(None), {})
        self.assertEqual(parse_daemon_env(""), {})
        self.assertEqual(parse_daemon_env("  "), {})

    def test_a_variable_that_could_run_code_in_the_daemon_is_refused(self):
        for name in ("LD_PRELOAD", "LD_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES", "PATH", "NODE_OPTIONS", "HOME", "N"):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "/tmp/chauffeur-config/evil.so"})

    def test_a_chauffeur_path_url_or_token_is_not_the_variants(self):
        for name in ("CHAUFFEUR_STATE_DIR", "CHAUFFEUR_CONFIG_DIR", "CHAUFFEUR_SKILLS_DIR", "CHAUFFEUR_DAEMON_URL", "CHAUFFEUR_DAEMON_TOKEN", "CHAUFFEUR_SOURCEFED", "CHAUFFEUR_FUTURE_PATH"):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "/elsewhere"})

    def test_a_value_must_be_a_scalar(self):
        for value in ({"a": 1}, [1], None):
            with self.assertRaises(ValueError, msg=repr(value)):
                parse_daemon_env({"CHAUFFEUR_JUDGE": value})

    def test_a_name_that_could_inject_shell_is_refused(self):
        for name in ("A=1 rm", "A;B", "$(x)", "1A", ""):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "x"})
        with self.assertRaises(ValueError):
            parse_daemon_env("[1]")

    def test_a_variant_cannot_set_a_judge_credential(self):
        for name in ("GEMINI_API_KEY", "TYPESAFE_API_KEY", "SUBQ_API_KEY", "FASTINO_API_KEY"):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "x"})

    def test_the_fixed_settings_win_over_the_variant(self):
        env = daemon_env({"CHAUFFEUR_STATE_DIR": "/elsewhere", "RUST_LOG": "debug"}, {"CHAUFFEUR_STATE_DIR": "/logs/agent/chauffeur"})
        self.assertEqual(env, {"CHAUFFEUR_STATE_DIR": "/logs/agent/chauffeur", "RUST_LOG": "debug"})


class ForwardedEnv(unittest.TestCase):
    def test_judge_credentials_come_only_from_harbors_environment(self):
        host = {"TYPESAFE_API_KEY": "host-key", "HOME": "/root", "AWS_SECRET": "no"}
        extra = {"TYPESAFE_API_KEY": "argv-key", "CHAUFFEUR_JUDGE": "subq", "CHAUFFEUR_STATE_DIR": "/x", "OTHER": "no"}
        self.assertEqual(forwarded_env(host, extra), {"TYPESAFE_API_KEY": "host-key", "CHAUFFEUR_JUDGE": "subq"})


def entry(name, kind=tarfile.REGTYPE, mode=0o644, link=""):
    info = tarfile.TarInfo(name)
    info.type, info.mode, info.linkname = kind, mode, link
    return info


class Unpack(unittest.TestCase):
    """The unpack command, run with this machine's sh and tar."""

    def unpack(self, entries, raw=None):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root, True)
        tarball = root / "chauffeur.tar.gz"
        if raw is not None:
            tarball.write_bytes(raw)
        else:
            with tarfile.open(tarball, "w:gz") as tar:
                for info in entries:
                    data = b"x" if info.isreg() else b""
                    info.size = len(data)
                    tar.addfile(info, io.BytesIO(data) if info.isreg() else None)
        prefix = root / "opt"
        result = subprocess.run(["sh", "-c", unpack_command(str(tarball), str(prefix))], capture_output=True, text=True)
        return result, prefix, tarball

    def test_plain_files_and_folders_unpack_without_their_permissions(self):
        result, prefix, tarball = self.unpack([entry("bin", tarfile.DIRTYPE, 0o755), entry("bin/chauffeur", mode=0o777)])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((prefix / "bin" / "chauffeur").is_file())
        self.assertFalse(os.stat(prefix / "bin" / "chauffeur").st_mode & 0o002)
        self.assertFalse(tarball.exists())

    def test_an_unsafe_entry_is_refused_before_anything_unpacks(self):
        for info in (
            entry("/etc/evil"),
            entry("../evil"),
            entry("bin/../../evil"),
            entry("bin/link", tarfile.SYMTYPE, link="/etc/passwd"),
            entry("bin/hard", tarfile.LNKTYPE, link="bin/chauffeur"),
            entry("bin/su", mode=0o4755),
            entry("bin/sg", mode=0o2755),
        ):
            result, prefix, _ = self.unpack([entry("bin/chauffeur"), info])
            self.assertNotEqual(result.returncode, 0, info.name)
            self.assertIn("unsafe entry", result.stderr, info.name)
            self.assertFalse(prefix.exists(), info.name)

    def test_a_tarball_tar_cannot_read_is_refused(self):
        result, prefix, _ = self.unpack([], raw=b"not a tarball")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("could not be read", result.stderr)
        self.assertFalse(prefix.exists())


@unittest.skipUnless(shutil.which("node"), "needs node")
class Npm(unittest.TestCase):
    def test_nodes_own_npm_runs_when_path_has_a_stub(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root, True)
        stub = root / "npm"
        stub.write_text("#!/bin/sh\necho stubbed >&2; exit 1\n")
        stub.chmod(0o755)
        env = {**os.environ, "PATH": f"{root}:{os.environ['PATH']}"}
        result = subprocess.run(["sh", "-c", f"{NPM} --version"], capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("stubbed", result.stderr)


if __name__ == "__main__":
    unittest.main()

"""python3 -m unittest, from bench/harbor; needs no Harbor."""

import unittest

from agent_env import daemon_env, forwarded_env, parse_daemon_env


class DaemonEnv(unittest.TestCase):
    def test_plain_names_pass_and_values_become_strings(self):
        self.assertEqual(
            parse_daemon_env('{"RUST_LOG": "debug", "CHAUFFEUR_N": 3, "CHAUFFEUR_ON": true}'),
            {"RUST_LOG": "debug", "CHAUFFEUR_N": "3", "CHAUFFEUR_ON": "true"},
        )
        self.assertEqual(parse_daemon_env(None), {})
        self.assertEqual(parse_daemon_env(""), {})
        self.assertEqual(parse_daemon_env("  "), {})

    def test_a_variable_that_could_run_code_in_the_daemon_is_refused(self):
        for name in ("LD_PRELOAD", "LD_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES", "PATH", "NODE_OPTIONS", "HOME", "N"):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "/tmp/chauffeur-config/evil.so"})

    def test_a_value_must_be_a_scalar(self):
        for value in ({"a": 1}, [1], None):
            with self.assertRaises(ValueError, msg=repr(value)):
                parse_daemon_env({"CHAUFFEUR_X": value})

    def test_a_name_that_could_inject_shell_is_refused(self):
        for name in ("A=1 rm", "A;B", "$(x)", "1A", ""):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "x"})
        with self.assertRaises(ValueError):
            parse_daemon_env("[1]")

    def test_a_variant_cannot_set_a_judge_credential(self):
        for name in ("TYPESAFE_API_KEY", "SUBQ_API_KEY", "FASTINO_API_KEY"):
            with self.assertRaises(ValueError, msg=name):
                parse_daemon_env({name: "x"})

    def test_the_fixed_settings_win_over_the_variant(self):
        env = daemon_env({"CHAUFFEUR_STATE_DIR": "/elsewhere", "RUST_LOG": "debug"}, {"CHAUFFEUR_STATE_DIR": "/logs/agent/chauffeur"})
        self.assertEqual(env, {"CHAUFFEUR_STATE_DIR": "/logs/agent/chauffeur", "RUST_LOG": "debug"})


class ForwardedEnv(unittest.TestCase):
    def test_judge_credentials_come_only_from_harbors_environment(self):
        host = {"TYPESAFE_API_KEY": "host-key", "HOME": "/root", "AWS_SECRET": "no"}
        extra = {"TYPESAFE_API_KEY": "argv-key", "CHAUFFEUR_DISABLE": "rules", "OTHER": "no"}
        self.assertEqual(forwarded_env(host, extra), {"TYPESAFE_API_KEY": "host-key", "CHAUFFEUR_DISABLE": "rules"})


if __name__ == "__main__":
    unittest.main()

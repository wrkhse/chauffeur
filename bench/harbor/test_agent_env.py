"""python3 -m unittest, from bench/harbor; needs no Harbor."""

import unittest

from agent_env import daemon_env, forwarded_env, parse_daemon_env


class DaemonEnv(unittest.TestCase):
    def test_plain_names_pass_and_values_become_strings(self):
        self.assertEqual(parse_daemon_env('{"RUST_LOG": "debug", "N": 3}'), {"RUST_LOG": "debug", "N": "3"})
        self.assertEqual(parse_daemon_env(None), {})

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

export default {
  schema_version: 2,
  id: "clean-up-opencode-test-sessions",
  name: "Clean up OpenCode test sessions",
  on: "turn_end",
  steps: [
    {
      id: "opencode-test",
      question: "Did the agent run OpenCode itself as a test this turn, with opencode run, opencode serve, or a request to its API that creates a session? Answer no when XDG_DATA_HOME was set to a throwaway folder for the run, or when the agent only read OpenCode's documentation or configuration.",
      yes_at_or_above: 0.7,
      minimum_confidence: 0.4,
    },
    {
      id: "sessions-left",
      question: "Judging by the recent activity, has the agent not yet deleted the sessions that test created (opencode session delete, or a DELETE to the API's session route)?",
      yes_at_or_above: 0.7,
      minimum_confidence: 0.4,
    },
  ],
  then: {
    delivery: "resume",
    text: "Chauffeur: Your OpenCode test left its sessions behind. Delete every session it created before you finish, with `opencode session delete <id>` (child sessions go with it); list them with `opencode api GET '/api/session?directory=<test directory>'`. The test's directory stays in the project list, so name it in your closing message for the user. Next time, point XDG_DATA_HOME and XDG_CONFIG_HOME at a temporary folder so nothing reaches the real database.",
  },
  cooldown_seconds: 600,
  admit(facts) {
    return facts.session_kind === "top_level";
  },
};

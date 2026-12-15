export default {
  schema_version: 2,
  id: "cheaper-subagent",
  name: "Subagent on a cheaper model",
  on: "tool_result",
  when: {
    tools: ["subagent"],
  },
  steps: [
    {
      id: "routine",
      question: "Is this subagent's task routine work that a smaller model handles well, such as searching, reading and summarising code or docs, or a mechanical edit, rather than hard design, debugging or review?",
      yes_at_or_above: 0.6,
      minimum_confidence: 0.2,
    },
  ],
  then: {
    delivery: "steer",
    text: "Chauffeur: the user asks that subagents doing routine work run on a cheaper model from your own provider. Pass model \"anthropic/claude-opus-5-5#low\" when you run on Claude Fable or Opus, or \"openai/gpt-6.1-terra#high\" when you run on GPT-6 Astra or GPT-6.1 Sol, on your next subagent calls.",
  },
  cooldown_seconds: 900,
  admit(facts) {
    return facts.session_kind === "top_level"
      && !facts.input.includes("\"model\"");
  },
};

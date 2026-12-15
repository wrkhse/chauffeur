export default {
  schema_version: 2,
  id: "twitter-via-browser",
  name: "X/Twitter through a browser",
  on: "tool_result",
  when: {
    tools: ["shell", "webfetch", "execute"],
  },
  steps: [
    {
      id: "misuse",
      question: "Does this call use a browser, browser-harness, or raw web requests to read or post on X/Twitter, where the twitter-cli skill does it directly?",
      yes_at_or_above: 0.7,
      minimum_confidence: 0.4,
    },
  ],
  then: {
    delivery: "steer",
    text: "Chauffeur: Use twitter-cli for X/Twitter instead of the browser; the skill below shows how.",
    skill: "twitter-cli",
  },
  cooldown_seconds: 120,
  admit(facts) {
    return !facts.input.includes("twitter-cli");
  },
};

export default {
  schema_version: 2,
  id: "github-via-browser",
  name: "GitHub through a browser",
  on: "tool_result",
  when: {
    tools: ["shell", "webfetch", "execute"],
  },
  steps: [
    {
      id: "misuse",
      question: "Does this call use a browser, browser-harness, or raw web requests (curl or fetch of github.com or api.github.com) to inspect or change GitHub repositories, files, issues, PRs, reviews, or actions where the gh command line can do it directly? Answer no when the call already runs gh or git. Ignore tasks that specifically require viewing or testing the GitHub web UI.",
      yes_at_or_above: 0.7,
      minimum_confidence: 0.4,
    },
  ],
  then: {
    delivery: "steer",
    text: "Chauffeur: Use gh for GitHub repository, PR, issue, and action access instead of browsing GitHub. For source files use gh api or gh repo clone as appropriate.",
  },
  cooldown_seconds: 120,
  admit(facts) {
    return !["gh ", "git ", "\"gh\"", "\"git\""].some((text) => facts.input.includes(text));
  },
};

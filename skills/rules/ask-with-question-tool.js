export default {
  schema_version: 2,
  id: "ask-with-question-tool",
  name: "Ask with the question tool",
  on: "turn_end",
  steps: [
    {
      id: "asked-in-prose",
      question: "Does the agent's closing message leave something for the user to decide or supply, such as a choice between ways forward, a preference, information or access it lacks, or permission to go on? Count questions under a heading like Open questions, and questions offered with a suggested or recommended answer, even when the user asked for findings or a plan. Answer no when the message only reports what it did, when it settles a question itself and needs nothing back, or when the questions are content the user asked for that are meant for someone else.",
      yes_at_or_above: 0.7,
      minimum_confidence: 0.4,
    },
  ],
  then: {
    delivery: "resume",
    text: "Chauffeur: Put that question to the user with the question tool, called directly or through Code Mode's execute (or whichever tool you have that asks the user with options), instead of in plain text. Give each way forward as an option, the one you recommend first and marked \"(Recommended)\", so the answer comes straight back into this same turn. Ask only for what you cannot decide yourself, then carry on from the answer.",
  },
  cooldown_seconds: 900,
  admit(facts) {
    return facts.session_kind === "top_level";
  },
};

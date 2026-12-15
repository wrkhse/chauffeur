export default {
  schema_version: 1,
  identity: {
    id: "workspace-edit-gate",
    name: "Edit approval",
    version: "3.0.0",
  },
  match: {
    events: ["permission.evaluate"],
    actions: ["edit"],
  },
  predicates: {
    required_evidence: ["resource_present"],
    forbidden_evidence: [],
  },
  decision: {
    id: "edit_serves_the_task",
    type: "noul",
    instructions: "OpenCode would ask the user before this edit. Is changing this exact file clearly part of carrying out the user's stated task? Answer no for files the task does not need, credentials or secrets, and configuration the user did not ask to change.",
    minimum_confidence: 0.4,
    positive_at_or_above: 0.7,
    negative_at_or_below: 0.3,
  },
  outcomes: {
    positive: {
      effect: "allow",
      message: "Chauffeur approved this edit: it serves your stated task.",
    },
    negative: {
      effect: "ask",
      message: "Chauffeur did not approve this edit; it looks outside your stated task.",
    },
    uncertain: {
      effect: "ask",
      message: "Chauffeur is unsure this edit serves your task; approve it if you intended it.",
    },
    missing_evidence: {
      effect: "ask",
      message: "The edit names no file.",
    },
    judge_failure: {
      effect: "ask",
      message: "Chauffeur could not judge this edit; approve it if you intended it.",
    },
    cooldown: {
      effect: "ask",
      message: "Unused: this contract has no cooldown.",
    },
  },
  cooldown_seconds: 0,
};

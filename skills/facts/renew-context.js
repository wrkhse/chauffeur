// Renew a resumed context once its prompt cache has gone cold and it is
// large: rereading it would cost more than summarizing it. Every fact is read
// first, so a question lacking any of them goes unanswered.
export default {
  id: "model-router/renew_context",
  answer(facts) {
    const { idle_seconds, cache_seconds, context_tokens, context_budget } = facts;
    return idle_seconds >= cache_seconds && context_tokens >= context_budget;
  },
};

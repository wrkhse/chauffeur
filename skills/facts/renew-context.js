// Renew a resumed context once its prompt cache has gone cold and it is
// large: rereading it would cost more than summarizing it.
export default {
  id: "model-router/renew_context",
  answer(facts) {
    return facts.idle_seconds >= facts.cache_seconds
      && facts.context_tokens >= facts.context_budget;
  },
};

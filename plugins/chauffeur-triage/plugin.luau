-- sourcefed `eventBefore` triage for Chauffeur.
--
-- Only `issue.comment` events carry a body worth judging. Every other kind
-- is annotated as skipped without calling the judge, so those events flow
-- through even when this plugin runs without the judge capability. A comment
-- with no judge is a script error; sourcefed keeps the event and logs it.
return {
  name = 'chauffeur-triage',
  tools = {},
  eventBefore = function(event, ctx)
    if event.kind ~= 'issue.comment' then
      return ctx.annotate({
        chauffeurTriaged = 'true',
        chauffeurOutcome = 'skip',
      })
    end

    local judgment = ctx.judge(event)
    local outcome = 'ask'
    if type(judgment) == 'table' and type(judgment.verdict) == 'table' and judgment.verdict.outcome then
      outcome = judgment.verdict.outcome
    end
    if outcome == 'deny' then return ctx.drop() end
    if outcome ~= 'allow' and outcome ~= 'ask' and outcome ~= 'deny' then
      outcome = 'ask'
    end
    return ctx.annotate({
      chauffeurTriaged = 'true',
      chauffeurOutcome = outcome,
    })
  end,
}

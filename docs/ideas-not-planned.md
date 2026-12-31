# Ideas not planned

Ideas that would make Blazer better but that are not planned. If one of them
matters to you, say so in an issue. Code is not accepted for now: see
[CONTRIBUTING.md](../CONTRIBUTING.md).

## Subscription quota awareness for agents

**What:** when a connection uses a subscription plan with a usage window (rather than pay-as-you-go API billing),
Blazer would know how much quota is left per model and when it resets, and would tell the agent.

**Why it helps:** today an agent that hits a quota limit just stops with an error. With this, a coordinator could see
"5 % left, resets at 19:14", decide to pause its swarm members instead of burning the rest, schedule a resume after the
reset, or move members to another model that still has quota. A subagent that gets a 429 would receive a structured
notice with the cause and the time left, instead of failing silently.

**Prior art:** Google Antigravity's swarm exposes this to the coordinator (remaining quota and reset time per model),
and injects a notice into the coordinator when a worker runs out.

**Why we don't plan it:** Blazer is used with pay-as-you-go API keys, where there is no quota window to track.
It only pays off for subscription-backed providers.

**Status of those connections:** the one subscription-backed connection in the tree — linking a ChatGPT account
instead of an API key — is **experimental and kept back**: the code stays, but it is not announced as available
until OpenAI gives permission. So this idea is still theoretical today, not something you would build against a
supported feature.

**Where it would touch:** provider connections (reading quota and reset time where the provider exposes them),
the swarm coordinator's tools, and the error path that turns a 429 into a stop.

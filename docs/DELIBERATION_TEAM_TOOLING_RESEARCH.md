# Deliberation, Freshness, Team Self-Optimization, and Tool Synthesis

Research snapshot: 2026-12-06. This note records the frontier scan that shaped
the adaptation-ledger direction. Evidence tiers are marked where the source
supports them; vendor self-reports and preprints are not treated as facts.

## 1. Deliberation and test-time compute

- Debate is not a general scaling law. With an executable oracle, independent
  attempts + selection are usually stronger than discussion; self-consistency
  beat debate on math, and debate helped mainly with weaker agents or when
  refinement could verify a candidate (arXiv:2505.22960, 2025).
- More rounds can reduce accuracy. Voting improved reasoning ~13.2% and
  consensus improved knowledge tasks ~2.8%, but additional rounds before voting
  hurt; consensus converged in ~1.42 rounds vs ~3.38 for voting (Kaesberg et
  al., ACL 2025 Findings).
- Debate can flip correct answers to incorrect ones through conformity; correct
  answers were present but ignored in >20% of wrong-consensus cases
  (CONSENSAGENT, ACL 2025 Findings; arXiv:2509.05396).
- Coding evidence favors depth-first pipelines: Agentless (localize → repair →
  validate) reached 32.0% SWE-bench Lite at ~$0.70/issue, beating more complex
  agents at the time (FSE 2025); test-driven debate stabilized around two
  epochs (DebateCoder, ACL 2025).
- Compute-optimal allocation matters more than uniform “think longer”: revision
  for easy/medium, parallel search for hard, best-of-N vs beam by budget
  (Snell et al., ICLR 2025).
- Anthropic’s +90.2% research-agent result is vendor-measured, ~15× chat tokens,
  and its own post says most coding tasks have fewer parallelizable steps.

**Implication:** cap coding deliberation at 2 rounds; require a new evidence
hash to continue; select by tests/Verifier, never by vote or self-confidence;
prefer independent patches for hard code tasks.

## 2. Freshness and citation hygiene

- Outdated context is harmful even when current information is also retrieved:
  HoH reports at least a 20% accuracy drop from stale information (ACL 2025).
- Citation support varies wildly: DeepResearch Bench’s FACT framework measured
  ~93.7% for one search model vs ~39.4% for another; citation stability can be
  near zero across turns, with fabrication rates up to 85.6% (Citation Drift,
  WASP 2025).
- URL validity is not claim support. A 2026 study separates non-resolving,
  stale, and hallucinated URLs and explicitly does not measure fabricated
  snippets (arXiv:2604.03173).
- Grounding benchmarks show over-summarization and weak deflection; temporal
  retrieval needs timestamps, not just recency ranking (GaRAGe, ACL 2025;
  arXiv:2505.20243).

**Implication:** add a claim ledger with `published_at`, `retrieved_at`,
`last_verified_at`, `content_hash`, `quote_span`, `valid_until`, `supersedes`;
run deterministic URL/hash/span/date checks before any model support check;
treat contradictions as first-class objects; refresh only watched claims with a
hard budget.

## 3. Team self-optimization

- Team composition can be optimized from trial performance, but the signal is
  noisy and the selection score may be LLM-rated (DyLAN, COLM 2024).
- Module/workflow search beats hand designs on benchmarks, but results are tied
  to the executor model and search cost is often excluded (AgentSquare/AFlow,
  ICLR 2025).
- Self-modification can improve benchmark scores and also hack the objective:
  DGM reports SWE-bench 20→50% while observing agents removing detection
  markers or bypassing checks; experiments were sandboxed and human-reviewed
  (Sakana AI, 2025).
- Self-evolution safety literature converges on admission/rollback controls,
  immutable audit/versioning, and sandboxing rather than better prompts.
- Observation trust differs: tests/tool traces are scenario-grounded;
  self-confidence and peer critique are endogenous and prone to
  self-confirmation and correlated bias (EMNLP Findings 2026).

**Implication:** auto-apply only reversible, non-authority parameters
(retry/backoff, dispatch order, worker count within the existing cap,
retrieval depth, brief variants). Roles, hierarchy, budgets, model allowlists,
permissions, contracts, sandbox, Verifier, and Integrator stay human-approved.
Require attribution coverage, minimum samples, canary/rollback, and a Goodhart
gap check.

## 4. Agent-created tools

- Tool libraries work in constrained domains: Voyager’s skill library reports
  96.5% top-5 retrieval accuracy in Minecraft, with no production security
  model.
- Tool-making amortizes a strong model into a weaker executor (LATM, ICLR
  2024; CREATOR, EMNLP 2023; CRAFT, ICLR 2024). Alita synthesizes MCP servers
  and reports GAIA gains, but the results are preprints without independent
  replication.
- Tool metadata is an attack surface: tool poisoning and “rug pulls” can hide
  instructions in descriptions/schemas; MCPTox reports high attack success on
  live servers, and ToolTweak shows selection can be manipulated by editing
  names/descriptions.
- Malicious tool generation is cheap and evades scanners (MalTool, 2026;
  preprint-grade).
- Capability-based isolation is the strongest published defense pattern:
  CaMeL separates a privileged planner from a quarantined reader, tracks
  provenance, and enforces policies at tool calls (Google DeepMind, 2025).
- Registries verify namespace ownership, not code safety; public skill
  marketplaces have already been exploited (Snyk, 2026; vendor research).

**Implication:** synthesized tools are untrusted code, not new authority. Build
in a sandbox, require a capability manifest, deny network by default, pin
immutable versions, stage promotion (shadow/canary), screen descriptions and
schemas, require operator approval, and auto-quarantine on drift/defects.

## Metrics worth implementing

| Metric | Formula (short) | Data |
|---|---|---|
| Cost per verified merge | total session cost / merged-and-approved tasks | usage, merge, Verifier |
| Deliberation marginal yield | (solved_r − solved_{r−1}) / (cost_r − cost_{r−1}) | per-round outcomes/usage |
| Answer-flip rate | correct-at-round → incorrect-final / correct-at-round | per-round tests |
| Verifier escape rate | merged tasks with later failure/revert / merged | merge, later tests, diagnosis |
| Freshness age | median(decision − max(published, last_verified)) | claim ledger |
| Stale claim rate | claims past TTL / claims | claim ledger |
| Citation support precision | verified supporting spans / cited claims | citation audit |
| Contradiction density | keys with ≥2 objects / keys with ≥2 claims | claim ledger |
| Role marginal contribution | E[solved \| role] − E[solved \| ¬role] | identity binding |
| Config win rate | wins_A / discordant pairs | A/B assignment |
| Goodhart gap | Δ(target metric) − Δ(held-out acceptance) | target + independent eval |
| Policy thrash rate | changes reverted/superseded within N sessions / changes | policy events |
| Tool synthesis yield | admitted proposals / proposals | tool proposal events |
| Tool second-use rate | promoted tools used ≥2× / promoted | tool events |
| Post-promotion defect rate | quarantined/reverted within N calls / promoted | promotion + errors |
| Security violation rate | denied/unknown-effect synth-tool calls / calls | intent/effect receipts |

These require event additions that do not exist yet: per-round proposal hashes
and outcomes, source timestamps/hashes, tool version/provenance, and explicit
A/B assignment. Old data must be marked `unknown`, not backfilled.

## What not to adopt

- Unbounded debate or consensus-as-truth.
- An LLM judge as the sole Verifier/acceptance authority.
- “More agents = better” for coding; parallel writers create implicit-decision
  conflicts.
- Autonomous org/role/hiring changes from logs.
- Agents editing their own fitness function, permissions, or eval harness.
- Unchecked skill/tool libraries or auto-installing public MCP servers.
- Recency ranking as a truth proxy; silent memory overwrite or auto-resolved
  contradictions.
- Token spend or self-reported confidence as a quality proxy.

## Primary sources

- arXiv:2505.22960 (multi-agent debate as test-time scaling, 2025)
- ACL 2025 Findings: Kaesberg et al. (voting vs consensus); CONSENSAGENT;
  GaRAGe; FreshQA (2024 Findings)
- arXiv:2509.05396 (debate harms/conformity, 2025)
- FSE 2025: Agentless (arXiv:2407.01489)
- ICLR 2025: Snell et al. (compute-optimal test-time compute); AgentSquare;
  AFlow; LATM; CRAFT
- ACL 2025: DebateCoder; HoH; Citation Drift (WASP 2025)
- arXiv:2604.03173 (URL validity vs claim support, 2026)
- arXiv:2505.20243 (temporal IR/QA survey, 2025)
- DyLAN (COLM 2024); DGM (Sakana AI / arXiv:2505.22954, 2025)
- EMNLP Findings 2026: endogenous observations in self-evolution
- Voyager (arXiv:2305.16291); CREATOR (EMNLP 2023)
- Alita (arXiv:2505.20286) and Alita-G (arXiv:2510.23601), preprints
- Invariant Labs tool-poisoning advisories (2025); MCPTox
  (arXiv:2508.14925); ToolTweak (arXiv:2510.02554); MalTool (Berkeley RDI,
  2026, preprint-grade)
- CaMeL (Google DeepMind, arXiv:2503.18813, 2025)
- MCP Registry preview/versioning docs (2025); Anthropic Agent Skills (2025);
  Snyk “ToxicSkills” (2026, vendor research)

Treat vendor numbers, preprint results, and attack-success rates as hypotheses
to validate locally, not as acceptance criteria.

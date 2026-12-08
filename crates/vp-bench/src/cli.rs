//! `vp-bench` / `vp bench` command surface.
//!
//! Exit codes are part of the contract:
//!
//! * `0` — every selected scenario solved;
//! * `1` — at least one selected scenario is unsolved;
//! * `2` — harness, configuration, report, or compatibility error.
//!
//! `vp bench report` exits 0 after successfully loading and rendering a report.
//! `vp bench compare` exits 0 only when both reports are fully solved and
//! comparable; an unsolved side returns 1, and a refused comparison returns 2.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use vp_store::paths;

use crate::compare::{CompareOptions, compare_reports};
use crate::metrics::{Pricing, PricingProvenance, format_optional, format_percent, format_usd};
use crate::profile::{HarnessProfileId, PROFILE_ADOPTION_LABEL};
use crate::provider::RealProviderSettings;
use crate::reliability::{
    MAX_RELIABILITY_SCENARIOS, MAX_RELIABILITY_TRIALS, ReliabilityArtifacts, ReliabilityReport,
    from_saved_report, resolve_k, write_reliability_artifacts,
};
use crate::report::{BenchReport, REPORT_CAVEAT, ReportArtifacts, load_report, write_artifacts};
use crate::runner::{BenchRunOptions, ProviderSelection, report_environment, run_scenarios};
use crate::scale_fault::{run_fault_report, run_scale_report};
use crate::scenario::{Availability, Scenario};

#[derive(Debug, Parser)]
#[command(
    name = "vp-bench",
    about = "Deterministic cost-per-solved-task benchmark harness",
    long_about = "Run disposable, scripted VerlinPark scenarios and report cost per solved task.\n\nExit codes: 0 all selected scenarios solved; 1 any scenario unsolved; 2 harness/config/report/comparison error."
)]
pub struct BenchCli {
    /// Print raw JSON instead of human-readable output.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: BenchCommand,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BenchCommand {
    /// List the scenario catalog, including unavailable entries and reasons.
    List,
    /// Run one or more scenarios with the deterministic fake provider by default.
    Run(RunArgs),
    /// Render a saved JSON report as Markdown (or JSON with --json).
    Report {
        /// JSON report emitted by `vp bench run`.
        file: PathBuf,
    },
    /// Compare two saved reports. Mismatched fixtures/acceptance/models are refused.
    Compare {
        a: PathBuf,
        b: PathBuf,
        /// Explicitly allow an apples-to-oranges comparison and label it.
        #[arg(long)]
        allow_mismatch: bool,
    },
    /// Reliability projection: pass@k, pass^k, flake rate, Lucky-Pass, and
    /// coordination overhead over repeated deterministic trials. This is
    /// observation-only and never a merge gate.
    Reliability(ReliabilityArgs),
    /// Deterministic 100-task plan validation and scheduled-dispatch harness.
    /// Uses the real vp-core validator and task scheduler; no provider call.
    Scale(ScaleArgs),
    /// Deterministic fake-provider fault matrix at state transitions.
    /// Provider retry/truncation/cancellation use a real AgentService session;
    /// duplicate-tool and batch-abort cases are labeled harness models.
    Fault,
    /// Deterministic prompt-contract audit: section sizes, hashes, and required
    /// clauses for every role. No provider call; this is not a model-quality
    /// benchmark.
    PromptAudit(PromptAuditArgs),
    /// Prompt-cache benchmark: deterministic simulator or explicit live mode.
    #[command(name = "cache-bench")]
    CacheBench {
        #[command(subcommand)]
        command: crate::cache_bench::CacheBenchCommand,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProviderArg {
    Fake,
    Real,
}

impl ProviderArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fake => "fake",
            Self::Real => "real",
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    /// Scenario id; repeatable. Defaults to all available scenarios.
    #[arg(long = "scenario")]
    pub scenarios: Vec<String>,
    /// Number of repetitions per scenario (1-100).
    #[arg(long, default_value_t = 1)]
    pub repetitions: usize,
    /// Directory for the JSON/Markdown/CSV report.
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Retain disposable fixture workspaces for debugging.
    #[arg(long)]
    pub keep_worktrees: bool,
    /// Provider mode. Fake is deterministic and performs no network I/O.
    #[arg(long, value_enum, default_value_t = ProviderArg::Fake)]
    pub provider: ProviderArg,
    /// Required acknowledgement for real-provider mode.
    #[arg(long)]
    pub allow_real_provider: bool,
    /// Model override for real-provider mode (also needs the environment gate).
    #[arg(long)]
    pub model: Option<String>,
    /// USD per million input tokens. Defaults to the illustrative scenario profile.
    #[arg(long)]
    pub input_price: Option<f64>,
    /// USD per million output tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub output_price: Option<f64>,
    /// USD per million cache-read tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub cache_read_price: Option<f64>,
    /// USD per million cache-write tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub cache_write_price: Option<f64>,
    /// Timeout for the harness-owned acceptance script (1-300 seconds).
    #[arg(long, default_value_t = 60)]
    pub acceptance_timeout_secs: u64,
    /// Override every scenario's wall-clock timeout (1-3600 seconds).
    #[arg(long)]
    pub timeout_secs: Option<u64>,
    /// Measurement-only harness profile (baseline or instrumented). It does
    /// not change runtime behavior or acceptance.
    #[arg(long, value_name = "baseline|instrumented")]
    pub profile: Option<HarnessProfileId>,
}

#[derive(Debug, Clone, Args)]
pub struct ScaleArgs {
    /// Worker cap used by the synthetic dispatch batches (1-10).
    #[arg(long, default_value_t = 10)]
    pub workers: usize,
}

#[derive(Debug, Clone, Args)]
pub struct PromptAuditArgs {
    /// Compare against a saved `vp bench prompt-audit --output` JSON snapshot.
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Maximum allowed `core/charter` byte growth vs the baseline (0-100).
    #[arg(long, default_value_t = 10.0)]
    pub max_growth_percent: f64,
    /// Write the current audit JSON snapshot to this path.
    #[arg(long)]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct ReliabilityArgs {
    /// Scenario id; repeatable. Defaults to all available scenarios.
    #[arg(long = "scenario")]
    pub scenarios: Vec<String>,
    /// Repeated deterministic trials per scenario (1-20 for a new run).
    #[arg(long, default_value_t = 5)]
    pub trials: usize,
    /// k for pass@k and pass^k. Zero means min(trials, 5).
    #[arg(long, default_value_t = 0)]
    pub k: u32,
    /// Analyze a saved `vp bench run` JSON report instead of running trials.
    /// This performs no provider call. Scenario filters still apply.
    #[arg(long)]
    pub from_report: Option<PathBuf>,
    /// Directory for the JSON/Markdown/CSV reliability report.
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Retain disposable fixture workspaces for debugging (run mode only).
    #[arg(long)]
    pub keep_worktrees: bool,
    /// Provider mode. Fake is deterministic and performs no network I/O.
    #[arg(long, value_enum, default_value_t = ProviderArg::Fake)]
    pub provider: ProviderArg,
    /// Required acknowledgement for real-provider mode.
    #[arg(long)]
    pub allow_real_provider: bool,
    /// Model override for real-provider mode (also needs the environment gate).
    #[arg(long)]
    pub model: Option<String>,
    /// USD per million input tokens. Defaults to the illustrative scenario profile.
    #[arg(long)]
    pub input_price: Option<f64>,
    /// USD per million output tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub output_price: Option<f64>,
    /// USD per million cache-read tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub cache_read_price: Option<f64>,
    /// USD per million cache-write tokens. Defaults to the scenario profile.
    #[arg(long)]
    pub cache_write_price: Option<f64>,
    /// Timeout for the harness-owned acceptance script (1-300 seconds).
    #[arg(long, default_value_t = 60)]
    pub acceptance_timeout_secs: u64,
    /// Override every scenario's wall-clock timeout (1-3600 seconds).
    #[arg(long)]
    pub timeout_secs: Option<u64>,
    /// Measurement-only harness profile (baseline or instrumented). It does
    /// not change runtime behavior or acceptance. Not applicable with
    /// --from-report, where the saved report selects the profile.
    #[arg(long, value_name = "baseline|instrumented")]
    pub profile: Option<HarnessProfileId>,
}

#[derive(Debug, Clone)]
pub struct CommandOutcome {
    pub exit_code: i32,
    pub human: String,
    pub json: Option<Value>,
}

pub async fn execute(command: BenchCommand, json_mode: bool) -> Result<CommandOutcome> {
    match command {
        BenchCommand::List => list_command(json_mode),
        BenchCommand::Run(args) => run_command(args, json_mode).await,
        BenchCommand::Report { file } => report_command(&file, json_mode),
        BenchCommand::Compare {
            a,
            b,
            allow_mismatch,
        } => compare_command(&a, &b, allow_mismatch, json_mode),
        BenchCommand::Reliability(args) => reliability_command(args, json_mode).await,
        BenchCommand::Scale(args) => scale_command(args, json_mode).await,
        BenchCommand::Fault => fault_command(json_mode).await,
        BenchCommand::PromptAudit(args) => prompt_audit_command(args, json_mode),
        BenchCommand::CacheBench { command } => {
            let exit_code = crate::cache_bench::execute(command, json_mode).await?;
            Ok(CommandOutcome {
                exit_code,
                human: String::new(),
                json: None,
            })
        }
    }
}

fn list_command(json_mode: bool) -> Result<CommandOutcome> {
    let catalog = Scenario::catalog();
    Scenario::validate_catalog(&catalog).map_err(anyhow::Error::msg)?;
    let mut human = String::from(
        "ID                             STATUS       FIXTURE        MERGES  VERIFIER  DESCRIPTION\n",
    );
    for scenario in &catalog {
        let status = match &scenario.availability {
            Availability::Available => "available".to_string(),
            Availability::Unavailable { .. } => "unavailable".to_string(),
        };
        let merges = scenario
            .requirements
            .expected_merges
            .count()
            .map(|count| count.to_string())
            .unwrap_or_else(|| "none".to_string());
        let verifier = match scenario.requirements.verifier {
            crate::scenario::VerifierRequirement::NotRequired => "no",
            crate::scenario::VerifierRequirement::AllApproved { .. } => "yes",
        };
        human.push_str(&format!(
            "{:<30} {:<12} {:<14} {:<7} {:<9} {}\n",
            scenario.id,
            status,
            scenario.fixture.as_str(),
            merges,
            verifier,
            scenario.description
        ));
        if let Some(reason) = scenario.availability.reason() {
            human.push_str(&format!("  unavailable: {reason}\n"));
        }
    }
    human.push_str(&format!(
        "\n{} scenario(s). Fake provider is the default; real-provider mode is opt-in.\n",
        catalog.len()
    ));
    let json = json_mode.then(|| {
        json!({
            "scenarios": catalog.iter().map(|scenario| json!({
                "id": scenario.id,
                "title": scenario.title,
                "description": scenario.description,
                "fixture": scenario.fixture.as_str(),
                "available": scenario.availability.is_available(),
                "unavailable_reason": scenario.availability.reason(),
                "expected_merges": scenario.requirements.expected_merges.count(),
                "verifier_required": scenario.requirements.verifier.required_tasks().is_some(),
                "repetitions_default": 1,
            })).collect::<Vec<_>>(),
        })
    });
    Ok(CommandOutcome {
        exit_code: 0,
        human,
        json,
    })
}

fn pass_label(passed: bool) -> &'static str {
    if passed { "PASS" } else { "FAIL" }
}

async fn scale_command(args: ScaleArgs, json_mode: bool) -> Result<CommandOutcome> {
    let report = run_scale_report(args.workers).await?;
    let exit_code = if report.passed { 0 } else { 1 };
    let mut human = format!(
        "vp bench scale: {}\n  {} tasks / {}-worker cap / {} dependency layers / {} departments\n  {} batches, peak {}, {}/{} tasks completed\n  checks: {}/{} passed, {} failed\n  boundary: real vp-core TeamPlan validation + task scheduler projection; synthetic claim/finish (no live Worker agents)\n",
        pass_label(report.passed),
        report.task_count,
        report.max_workers,
        report.dependency_layers,
        report.department_count,
        report.batch_count,
        report.peak_batch,
        report.completed_tasks,
        report.task_count,
        report.checks_passed,
        report.checks_total,
        report.checks_failed,
    );
    for check in report.checks.iter().filter(|check| !check.passed) {
        human.push_str(&format!("  FAIL {}: {}\n", check.name, check.detail));
    }
    let json = json_mode.then(|| {
        json!({
            "exit_code": exit_code,
            "report": &report,
        })
    });
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

async fn fault_command(json_mode: bool) -> Result<CommandOutcome> {
    let report = run_fault_report().await?;
    let exit_code = if report.passed { 0 } else { 1 };
    let mut human = format!(
        "vp bench fault: {}\n  {}/{} cases passed, {}/{} checks passed, {} failed\n  boundary: real AgentService runs for retry/truncation/cancellation; duplicate-tool and batch-abort cases are harness models\n",
        pass_label(report.passed),
        report.cases_passed,
        report.case_count,
        report.checks_passed,
        report.checks_total,
        report.checks_failed,
    );
    for case in &report.cases {
        human.push_str(&format!(
            "  {} {} [{}]\n",
            pass_label(case.passed),
            case.id,
            case.boundary.as_str()
        ));
        for check in case.checks.iter().filter(|check| !check.passed) {
            human.push_str(&format!("    FAIL {}: {}\n", check.name, check.detail));
        }
    }
    let json = json_mode.then(|| {
        json!({
            "exit_code": exit_code,
            "report": &report,
        })
    });
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

const PROMPT_AUDIT_SCHEMA: &str = "verlinpark.prompt_audit.v1";
const PROMPT_AUDIT_CAVEAT: &str = "Structural prompt-contract audit only; it does not measure model quality, verifier pass rate, retries, unknown effects, or cost. Live A/B requires real-provider runs and separate reporting.";

#[derive(Debug, Deserialize)]
struct PromptAuditBaseline {
    #[serde(default)]
    schema: Option<String>,
    roles: Vec<PromptAuditBaselineRole>,
}

#[derive(Debug, Deserialize)]
struct PromptAuditBaselineRole {
    role: String,
    #[serde(default)]
    core_charter_bytes: usize,
    #[serde(default)]
    clauses: Vec<PromptAuditBaselineClause>,
}

#[derive(Debug, Deserialize)]
struct PromptAuditBaselineClause {
    id: String,
    #[serde(default)]
    present: bool,
}

fn prompt_audit_command(args: PromptAuditArgs, json_mode: bool) -> Result<CommandOutcome> {
    if !(0.0..=100.0).contains(&args.max_growth_percent) {
        bail!("--max-growth-percent must be 0-100");
    }
    let roles = vp_core::agent::audit_role_prompts();
    if roles.is_empty() {
        bail!("prompt audit returned no roles");
    }
    let mut passed = roles.iter().all(|row| row.passed);
    let mut diffs = Vec::new();
    if let Some(path) = args.baseline.as_deref() {
        let baseline = load_prompt_audit_baseline(path)?;
        if let Some(schema) = baseline.schema.as_deref()
            && schema != PROMPT_AUDIT_SCHEMA
        {
            bail!("unsupported prompt audit schema '{schema}'; expected {PROMPT_AUDIT_SCHEMA}");
        }
        let mut current_by_role = roles
            .iter()
            .map(|row| (row.role.as_str(), row))
            .collect::<std::collections::BTreeMap<_, _>>();
        for old in &baseline.roles {
            let Some(current) = current_by_role.remove(old.role.as_str()) else {
                passed = false;
                diffs.push(json!({"kind": "role_removed", "role": old.role}));
                continue;
            };
            if old.core_charter_bytes > 0 && current.core_charter_bytes > old.core_charter_bytes {
                let growth = ((current.core_charter_bytes - old.core_charter_bytes) as f64
                    / old.core_charter_bytes as f64)
                    * 100.0;
                if growth > args.max_growth_percent {
                    passed = false;
                    diffs.push(json!({
                        "kind": "core_charter_growth",
                        "role": old.role,
                        "baseline_bytes": old.core_charter_bytes,
                        "current_bytes": current.core_charter_bytes,
                        "growth_percent": growth,
                    }));
                }
            }
            for old_clause in &old.clauses {
                if old_clause.present
                    && !current
                        .clauses
                        .iter()
                        .any(|clause| clause.id == old_clause.id && clause.present)
                {
                    passed = false;
                    diffs.push(json!({
                        "kind": "clause_removed",
                        "role": old.role,
                        "clause": old_clause.id,
                    }));
                }
            }
        }
        for role in current_by_role.keys() {
            diffs.push(json!({"kind": "role_added", "role": role}));
        }
    }
    if let Some(path) = args.output.as_deref() {
        write_prompt_audit_snapshot(path, &roles)?;
    }
    let exit_code = if passed { 0 } else { 1 };
    let human = render_prompt_audit_summary(&roles, args.baseline.as_deref(), &diffs, exit_code);
    let json = json_mode.then(|| {
        json!({
            "exit_code": exit_code,
            "schema": PROMPT_AUDIT_SCHEMA,
            "passed": passed,
            "roles": roles,
            "baseline": args.baseline.as_ref(),
            "output": args.output.as_ref(),
            "diffs": diffs,
            "caveat": PROMPT_AUDIT_CAVEAT,
        })
    });
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

fn load_prompt_audit_baseline(path: &Path) -> Result<PromptAuditBaseline> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading prompt audit baseline {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("parsing prompt audit baseline {}", path.display()))
}

fn write_prompt_audit_snapshot(
    path: &Path,
    roles: &[vp_core::agent::RolePromptAudit],
) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let generated_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "unknown".to_string());
    let body = json!({
        "schema": PROMPT_AUDIT_SCHEMA,
        "generated_at": generated_at,
        "roles": roles,
        "caveat": PROMPT_AUDIT_CAVEAT,
    });
    let text = serde_json::to_string_pretty(&body)?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

fn render_prompt_audit_summary(
    roles: &[vp_core::agent::RolePromptAudit],
    baseline: Option<&Path>,
    diffs: &[Value],
    exit_code: i32,
) -> String {
    let mut human = format!(
        "vp bench prompt-audit: {}\nrole       profile       bytes  ~tokens  hash          missing\n",
        pass_label(exit_code == 0)
    );
    for row in roles {
        let hash = row
            .core_charter_sha256
            .get(..12)
            .unwrap_or(&row.core_charter_sha256);
        let missing = if row.missing_clauses.is_empty() {
            "none".to_string()
        } else {
            row.missing_clauses.join(",")
        };
        human.push_str(&format!(
            "{:<10} {:<12} {:>6} {:>8} {:<12} {}\n",
            row.role,
            row.profile,
            row.core_charter_bytes,
            row.core_charter_estimated_tokens,
            hash,
            missing
        ));
    }
    human.push_str(&format!(
        "baseline: {}\n",
        baseline
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "none".to_string())
    ));
    for diff in diffs {
        human.push_str(&format!("diff: {diff}\n"));
    }
    human.push_str(&format!(
        "caveat: {PROMPT_AUDIT_CAVEAT}\nexit: {exit_code}\n"
    ));
    human
}

async fn run_command(args: RunArgs, json_mode: bool) -> Result<CommandOutcome> {
    if args.provider == ProviderArg::Fake && args.allow_real_provider {
        bail!("--allow-real-provider is only valid with --provider real");
    }
    if args.provider == ProviderArg::Fake && args.model.is_some() {
        bail!("--model is only valid with --provider real");
    }
    let mut selected = select_scenarios(&args.scenarios)?;
    apply_pricing(
        &mut selected,
        &PricingOverrides {
            input: args.input_price,
            output: args.output_price,
            cache_read: args.cache_read_price,
            cache_write: args.cache_write_price,
        },
    )?;
    let provider = provider_selection(
        args.provider,
        args.allow_real_provider,
        args.model.as_deref(),
    )?;
    let options = BenchRunOptions {
        repetitions: args.repetitions,
        keep_worktrees: args.keep_worktrees,
        provider,
        acceptance_timeout_secs: args.acceptance_timeout_secs,
        timeout_override_secs: args.timeout_secs,
        profile: args.profile.unwrap_or_default(),
    };
    let runs = run_scenarios(&selected, &options).await?;
    let (host, commit, dirty) = report_environment();
    let generated_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "unknown".to_string());
    let report = BenchReport::build(
        runs,
        &selected,
        args.repetitions,
        generated_at,
        commit,
        dirty,
        host,
    )?;
    let output_dir = args
        .output
        .clone()
        .unwrap_or_else(|| paths::data_dir().join("bench"));
    let artifacts = write_artifacts(&report, &output_dir)?;
    let exit_code = benchmark_exit_code(report.all_solved(), report.harness_faults());
    let human = render_run_summary(&report, &artifacts, exit_code);
    let json = json_mode.then(|| {
        json!({
            "exit_code": exit_code,
            "report": report,
            "artifacts": artifacts,
            "output_dir": output_dir,
        })
    });
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

#[derive(Debug, Clone, Copy)]
struct PricingOverrides {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

fn select_scenarios(ids: &[String]) -> Result<Vec<Scenario>> {
    let catalog = Scenario::catalog();
    Scenario::validate_catalog(&catalog).map_err(anyhow::Error::msg)?;
    let selected = if ids.is_empty() {
        catalog
            .into_iter()
            .filter(|scenario| scenario.availability.is_available())
            .collect::<Vec<_>>()
    } else {
        let available = catalog
            .into_iter()
            .map(|scenario| (scenario.id.clone(), scenario))
            .collect::<std::collections::HashMap<_, _>>();
        let mut selected = Vec::new();
        for id in ids {
            let scenario = available
                .get(id)
                .cloned()
                .with_context(|| format!("unknown benchmark scenario '{id}'"))?;
            if let Some(reason) = scenario.availability.reason() {
                bail!("scenario '{id}' is unavailable in this build: {reason}");
            }
            selected.push(scenario);
        }
        selected
    };
    if selected.is_empty() {
        bail!("no runnable benchmark scenarios were selected");
    }
    Ok(selected)
}

fn apply_pricing(scenarios: &mut [Scenario], overrides: &PricingOverrides) -> Result<()> {
    for scenario in scenarios {
        let (pricing, provenance) = pricing_from_options(scenario.config.pricing, overrides)?;
        scenario.config.pricing = pricing;
        scenario.config.pricing_provenance = provenance;
    }
    Ok(())
}

fn pricing_from_options(
    base: Pricing,
    overrides: &PricingOverrides,
) -> Result<(Pricing, PricingProvenance)> {
    let pricing = Pricing {
        input_usd_per_million: overrides.input.unwrap_or(base.input_usd_per_million),
        output_usd_per_million: overrides.output.unwrap_or(base.output_usd_per_million),
        cache_read_usd_per_million: overrides
            .cache_read
            .unwrap_or(base.cache_read_usd_per_million),
        cache_write_usd_per_million: overrides
            .cache_write
            .unwrap_or(base.cache_write_usd_per_million),
    };
    pricing.validate().map_err(anyhow::Error::msg)?;
    let provenance = PricingProvenance::from_overrides(
        overrides.input.is_some(),
        overrides.output.is_some(),
        overrides.cache_read.is_some(),
        overrides.cache_write.is_some(),
    );
    Ok((pricing, provenance))
}

fn provider_selection(
    provider: ProviderArg,
    allow_real_provider: bool,
    model: Option<&str>,
) -> Result<ProviderSelection> {
    match provider {
        ProviderArg::Fake => Ok(ProviderSelection::Fake),
        ProviderArg::Real => {
            if !allow_real_provider {
                bail!(
                    "real-provider mode requires --allow-real-provider and {} = 1",
                    RealProviderSettings::GATE_ENV
                );
            }
            Ok(ProviderSelection::Real(RealProviderSettings::from_env(
                model,
            )?))
        }
    }
}

async fn reliability_command(args: ReliabilityArgs, json_mode: bool) -> Result<CommandOutcome> {
    if args.from_report.is_none() {
        if args.provider == ProviderArg::Fake && args.allow_real_provider {
            bail!("--allow-real-provider is only valid with --provider real");
        }
        if args.provider == ProviderArg::Fake && args.model.is_some() {
            bail!("--model is only valid with --provider real");
        }
        if args.trials == 0 || args.trials > MAX_RELIABILITY_TRIALS || args.trials > 20 {
            bail!("--trials must be 1-20 for a new reliability run");
        }
    } else if args.provider != ProviderArg::Fake
        || args.allow_real_provider
        || args.model.is_some()
        || args.input_price.is_some()
        || args.output_price.is_some()
        || args.cache_read_price.is_some()
        || args.cache_write_price.is_some()
        || args.keep_worktrees
        || args.timeout_secs.is_some()
        || args.profile.is_some()
    {
        bail!(
            "--from-report analyzes a saved report; provider, pricing, worktree, timeout, and profile flags are not applicable"
        );
    }
    let generated_at = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "unknown".to_string());
    let report = if let Some(path) = args.from_report.as_deref() {
        from_saved_report(path, &args.scenarios, args.k)?
    } else {
        let mut selected = select_scenarios(&args.scenarios)?;
        if selected.len() > MAX_RELIABILITY_SCENARIOS {
            bail!(
                "reliability selection is limited to {MAX_RELIABILITY_SCENARIOS} scenarios, got {}",
                selected.len()
            );
        }
        apply_pricing(
            &mut selected,
            &PricingOverrides {
                input: args.input_price,
                output: args.output_price,
                cache_read: args.cache_read_price,
                cache_write: args.cache_write_price,
            },
        )?;
        let k = resolve_k(args.k, args.trials)?;
        let provider = provider_selection(
            args.provider,
            args.allow_real_provider,
            args.model.as_deref(),
        )?;
        let options = BenchRunOptions {
            repetitions: args.trials,
            keep_worktrees: args.keep_worktrees,
            provider,
            acceptance_timeout_secs: args.acceptance_timeout_secs,
            timeout_override_secs: args.timeout_secs,
            profile: args.profile.unwrap_or_default(),
        };
        let runs = run_scenarios(&selected, &options).await?;
        ReliabilityReport::build(&runs, &selected, k, "run", generated_at)?
    };
    let output_dir = args
        .output
        .clone()
        .unwrap_or_else(|| paths::data_dir().join("bench"));
    let artifacts = write_reliability_artifacts(&report, &output_dir)?;
    let exit_code = benchmark_exit_code(report.all_solved(), report.summary.harness_faults);
    let human = render_reliability_summary(&report, &artifacts, exit_code);
    let json = json_mode.then(|| {
        json!({
            "exit_code": exit_code,
            "report": report,
            "artifacts": artifacts,
            "output_dir": output_dir,
        })
    });
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

fn render_reliability_summary(
    report: &ReliabilityReport,
    artifacts: &ReliabilityArtifacts,
    exit_code: i32,
) -> String {
    let mut human = format!(
        "vp bench reliability · {} scenario(s) × {} trial(s) · k={}\n",
        report.selection.scenario_ids.len(),
        report.selection.trials,
        report.selection.k
    );
    for scenario in &report.scenarios {
        human.push_str(&format!(
            "{:<30} {}/{} solved · pass@k {} · pass^k {} · flake {} · overhead {} · cost/solved {} USD · lucky {}\n",
            scenario.scenario_id,
            scenario.solved,
            scenario.trials,
            format_optional(scenario.pass_at_k, 4),
            format_optional(scenario.pass_power_k, 4),
            format_optional(scenario.flake_rate, 3),
            format_optional(scenario.coordination.ratio, 3),
            format_optional(scenario.cost_per_solved_task_usd, 6),
            scenario.lucky_pass.flagged_runs
        ));
    }
    human.push_str(&format!(
        "profile: {} · {} · fingerprint {}\n",
        report.harness_profile.id.as_str(),
        PROFILE_ADOPTION_LABEL,
        report.harness_profile.fingerprint
    ));
    human.push_str(&format!(
        "summary: {}/{} runs solved · mean pass@k {} · flaky {} · coordination {} · cost/solved task {} USD\n",
        report.summary.solved_runs,
        report.summary.run_count,
        format_optional(report.summary.mean_pass_at_k, 4),
        report.summary.flaky_scenarios,
        format_optional(report.summary.coordination.ratio, 3),
        format_optional(report.summary.cost_per_solved_task_usd, 6)
    ));
    human.push_str(&format!("json: {}\n", artifacts.json_path.display()));
    human.push_str(&format!(
        "markdown: {}\n",
        artifacts.markdown_path.display()
    ));
    human.push_str(&format!("csv: {}\n", artifacts.csv_path.display()));
    human.push_str(&format!("exit: {exit_code}\n"));
    human.push_str(&format!("caveat: {}\n", report.caveat));
    human
}

fn report_command(file: &std::path::Path, json_mode: bool) -> Result<CommandOutcome> {
    let report = load_report(file)?;
    let human = report.to_markdown();
    let json = json_mode.then(|| json!({"report": report}));
    Ok(CommandOutcome {
        exit_code: 0,
        human,
        json,
    })
}

fn compare_command(
    a: &std::path::Path,
    b: &std::path::Path,
    allow_mismatch: bool,
    json_mode: bool,
) -> Result<CommandOutcome> {
    let a_report = load_report(a)?;
    let b_report = load_report(b)?;
    let comparison = compare_reports(
        &a_report,
        &b_report,
        a.to_path_buf(),
        b.to_path_buf(),
        CompareOptions { allow_mismatch },
    )
    .map_err(anyhow::Error::msg)?;
    let exit_code =
        if comparison.comparable && comparison.a_all_solved() && comparison.b_all_solved() {
            0
        } else {
            1
        };
    let human = comparison.to_markdown();
    let json = json_mode.then(|| json!({"comparison": comparison}));
    Ok(CommandOutcome {
        exit_code,
        human,
        json,
    })
}

fn benchmark_exit_code(all_solved: bool, harness_faults: usize) -> i32 {
    if harness_faults > 0 {
        2
    } else if all_solved {
        0
    } else {
        1
    }
}

#[cfg(test)]
fn pricing_with_overrides(args: &RunArgs, base: Pricing) -> Result<Pricing> {
    Ok(pricing_from_options(
        base,
        &PricingOverrides {
            input: args.input_price,
            output: args.output_price,
            cache_read: args.cache_read_price,
            cache_write: args.cache_write_price,
        },
    )?
    .0)
}

fn render_run_summary(report: &BenchReport, artifacts: &ReportArtifacts, exit_code: i32) -> String {
    let mut human = format!(
        "vp bench · {} scenario(s) × {} repetition(s)\n",
        report.selection.scenario_ids.len(),
        report.selection.repetitions
    );
    for scenario in &report.scenarios {
        human.push_str(&format!(
            "{:<30} {}/{} solved · cost/solved {} USD · tokens/solved {} · cache {} · verifier {} · merge {}\n",
            scenario.scenario_id,
            scenario.solved_runs,
            scenario.repetitions,
            format_optional(scenario.cost_per_solved_task_usd, 6),
            format_optional(scenario.tokens_per_solved_task, 1),
            format_percent(scenario.cache_hit_ratio),
            format_percent(scenario.verifier_pass_rate),
            format_percent(scenario.merge_rate),
        ));
    }
    human.push_str(&format!(
        "profile: {} · {} · fingerprint {}\n",
        report.harness_profile.id.as_str(),
        PROFILE_ADOPTION_LABEL,
        report.harness_profile.fingerprint
    ));
    human.push_str(&format!(
        "summary: {}/{} runs solved · total cost {} USD · {} harness fault(s)\n",
        report.summary.solved_runs,
        report.summary.run_count,
        format_usd(report.summary.total_cost_usd),
        report.summary.harness_faults
    ));
    human.push_str(&format!("report: {}\n", artifacts.json_path.display()));
    human.push_str(&format!(
        "markdown: {}\n",
        artifacts.markdown_path.display()
    ));
    human.push_str(&format!("csv: {}\n", artifacts.csv_path.display()));
    human.push_str(&format!(
        "provider: {} · model: {} · prices USD/M: in {} out {} cache-read {} cache-write {} · provenance {}\n",
        report.provider.mode,
        report.provider.model,
        format_usd(report.pricing.input_usd_per_million),
        format_usd(report.pricing.output_usd_per_million),
        format_usd(report.pricing.cache_read_usd_per_million),
        format_usd(report.pricing.cache_write_usd_per_million),
        report.pricing_provenance.label()
    ));
    human.push_str(&format!("exit: {exit_code}\n"));
    human.push_str(&format!("caveat: {REPORT_CAVEAT}\n"));
    human
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_list_run_report_and_compare() {
        let cli = BenchCli::parse_from(["vp-bench", "list"]);
        assert!(matches!(cli.command, BenchCommand::List));

        let cli = BenchCli::parse_from([
            "vp-bench",
            "run",
            "--scenario",
            "baseline-single-session",
            "--repetitions",
            "3",
            "--output",
            "/tmp/bench",
            "--input-price",
            "1.5",
        ]);
        match cli.command {
            BenchCommand::Run(args) => {
                assert_eq!(args.scenarios, vec!["baseline-single-session"]);
                assert_eq!(args.repetitions, 3);
                assert_eq!(args.output.unwrap().to_string_lossy(), "/tmp/bench");
                assert_eq!(args.input_price, Some(1.5));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = BenchCli::parse_from([
            "vp-bench",
            "reliability",
            "--scenario",
            "baseline-single-session",
            "--trials",
            "5",
            "--k",
            "3",
        ]);
        match cli.command {
            BenchCommand::Reliability(args) => {
                assert_eq!(args.scenarios, vec!["baseline-single-session"]);
                assert_eq!(args.trials, 5);
                assert_eq!(args.k, 3);
                assert!(args.from_report.is_none());
                assert_eq!(args.provider, ProviderArg::Fake);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = BenchCli::parse_from([
            "vp-bench",
            "reliability",
            "--from-report",
            "report.json",
            "--k",
            "2",
        ]);
        match cli.command {
            BenchCommand::Reliability(args) => {
                assert_eq!(args.from_report.unwrap().to_string_lossy(), "report.json");
                assert_eq!(args.k, 2);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = BenchCli::parse_from(["vp-bench", "report", "report.json"]);
        assert!(matches!(cli.command, BenchCommand::Report { .. }));

        let cli = BenchCli::parse_from(["vp-bench", "compare", "a.json", "b.json"]);
        match cli.command {
            BenchCommand::Compare { allow_mismatch, .. } => assert!(!allow_mismatch),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_measurement_profiles_and_rejects_unknown_names() {
        let cli = BenchCli::parse_from([
            "vp-bench",
            "run",
            "--scenario",
            "baseline-single-session",
            "--profile",
            "instrumented",
        ]);
        match cli.command {
            BenchCommand::Run(args) => {
                assert_eq!(args.profile, Some(HarnessProfileId::Instrumented));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = BenchCli::parse_from([
            "vp-bench",
            "reliability",
            "--scenario",
            "baseline-single-session",
            "--profile",
            "baseline",
        ]);
        match cli.command {
            BenchCommand::Reliability(args) => {
                assert_eq!(args.profile, Some(HarnessProfileId::Baseline));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let error = BenchCli::try_parse_from([
            "vp-bench",
            "run",
            "--scenario",
            "baseline-single-session",
            "--profile",
            "future",
        ])
        .unwrap_err();
        assert!(
            error.to_string().contains("unknown harness profile"),
            "{error}"
        );
    }

    #[test]
    fn list_is_a_successful_compact_summary() {
        let outcome = list_command(false).unwrap();
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.human.contains("baseline-single-session"));
        assert!(outcome.human.contains("tool-output-paging-on"));
        assert!(outcome.human.contains("available"));
        assert!(!outcome.human.contains("unavailable:"));
        assert!(outcome.json.is_none());
    }

    #[tokio::test]
    async fn fake_provider_flags_are_rejected_without_real_mode() {
        let args = RunArgs {
            scenarios: vec![],
            repetitions: 1,
            output: None,
            keep_worktrees: false,
            provider: ProviderArg::Fake,
            allow_real_provider: true,
            model: None,
            input_price: None,
            output_price: None,
            cache_read_price: None,
            cache_write_price: None,
            acceptance_timeout_secs: 60,
            timeout_secs: None,
            profile: None,
        };
        let error = run_command(args, false).await.unwrap_err();
        assert!(error.to_string().contains("only valid"));
    }

    #[test]
    fn parses_cache_bench_subcommand_and_controls() {
        let cli = BenchCli::parse_from([
            "vp-bench",
            "cache-bench",
            "run",
            "--cold-start",
            "--turns",
            "24",
            "--csv",
        ]);
        match cli.command {
            BenchCommand::CacheBench {
                command: crate::cache_bench::CacheBenchCommand::Run(args),
            } => {
                assert!(args.cold_start);
                assert_eq!(args.turns, 24);
                assert!(args.csv);
                assert!(!args.live);
            }
            other => panic!("expected cache-bench run, got {other:?}"),
        }
        let cli = BenchCli::parse_from([
            "vp-bench",
            "cache-bench",
            "compare",
            "a.json",
            "b.json",
            "--allow-mismatch",
        ]);
        assert!(matches!(
            cli.command,
            BenchCommand::CacheBench {
                command: crate::cache_bench::CacheBenchCommand::Compare {
                    allow_mismatch: true,
                    ..
                }
            }
        ));
    }

    #[test]
    fn parses_prompt_audit_and_accepts_a_clean_baseline() {
        let cli = BenchCli::parse_from([
            "vp-bench",
            "prompt-audit",
            "--baseline",
            "old.json",
            "--max-growth-percent",
            "5",
            "--output",
            "new.json",
        ]);
        match cli.command {
            BenchCommand::PromptAudit(args) => {
                assert_eq!(args.baseline.unwrap().to_string_lossy(), "old.json");
                assert_eq!(args.max_growth_percent, 5.0);
                assert_eq!(args.output.unwrap().to_string_lossy(), "new.json");
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let dir = tempfile::TempDir::new().unwrap();
        let output = dir.path().join("audit.json");
        let first = prompt_audit_command(
            PromptAuditArgs {
                baseline: None,
                max_growth_percent: 10.0,
                output: Some(output.clone()),
            },
            false,
        )
        .unwrap();
        assert_eq!(first.exit_code, 0);
        assert!(first.human.contains("leader"));
        assert!(first.human.contains("PASS"));
        assert!(output.exists());

        let second = prompt_audit_command(
            PromptAuditArgs {
                baseline: Some(output),
                max_growth_percent: 10.0,
                output: None,
            },
            false,
        )
        .unwrap();
        assert_eq!(second.exit_code, 0);
        assert!(second.human.contains("baseline:"));
    }

    #[test]
    fn prompt_audit_detects_growth_and_a_removed_clause() {
        let dir = tempfile::TempDir::new().unwrap();
        let output = dir.path().join("audit.json");
        let first = prompt_audit_command(
            PromptAuditArgs {
                baseline: None,
                max_growth_percent: 10.0,
                output: Some(output.clone()),
            },
            false,
        )
        .unwrap();
        assert_eq!(first.exit_code, 0);

        let text = std::fs::read_to_string(&output).unwrap();
        let mut value: Value = serde_json::from_str(&text).unwrap();
        value["roles"][0]["core_charter_bytes"] = json!(1);
        value["roles"][0]["clauses"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "ghost", "present": true}));
        std::fs::write(&output, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        let failed = prompt_audit_command(
            PromptAuditArgs {
                baseline: Some(output),
                max_growth_percent: 10.0,
                output: None,
            },
            false,
        )
        .unwrap();
        assert_eq!(failed.exit_code, 1);
        assert!(failed.human.contains("core_charter_growth"));
        assert!(failed.human.contains("clause_removed"));
    }

    #[test]
    fn exit_code_contract_is_explicit() {
        assert_eq!(benchmark_exit_code(true, 0), 0);
        assert_eq!(benchmark_exit_code(false, 0), 1);
        assert_eq!(benchmark_exit_code(false, 1), 2);
        assert_eq!(benchmark_exit_code(true, 1), 2);
    }

    #[test]
    fn pricing_overrides_are_explicit_and_validated() {
        let mut args = RunArgs {
            scenarios: vec![],
            repetitions: 1,
            output: None,
            keep_worktrees: false,
            provider: ProviderArg::Fake,
            allow_real_provider: false,
            model: None,
            input_price: Some(1.0),
            output_price: Some(2.0),
            cache_read_price: Some(0.1),
            cache_write_price: Some(0.2),
            acceptance_timeout_secs: 60,
            timeout_secs: None,
            profile: None,
        };
        let pricing = pricing_with_overrides(&args, Pricing::benchmark_default()).unwrap();
        assert_eq!(pricing.input_usd_per_million, 1.0);
        assert_eq!(pricing.output_usd_per_million, 2.0);
        args.input_price = Some(-1.0);
        assert!(pricing_with_overrides(&args, Pricing::benchmark_default()).is_err());
    }
}

mod dashboard;
mod prepare;
mod stop;
mod wait;

pub(super) use dashboard::{dashboard, UiLaunchOptions};
use prepare::{allocate_task_ids, create_task_record, rollback_created, sandbox_policy};
pub(super) use prepare::{resolve_verify_extra_rw_paths, spawn, worktree_policy};
use stop::stop_and_wait;
pub(super) use stop::{stop_all, stop_task, StopOutcome};
use wait::wait_for_tasks;

use crate::{
    adapter::{self, CommandSpec},
    config::{CageConfig, VerifyConfig},
    git::{
        self,
        worktree::{self, TaskLease, WorktreeRecord},
        RepoContext,
    },
    observer::verifier::DEFAULT_VERIFY_TIMEOUT,
    runner::{
        tailer::LogTracker,
        worker::{self, WorkerJob},
        SignalShutdown,
    },
    sandbox::{self, create_driver, SandboxTier},
};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default)]
pub(super) struct RunOptions {
    pub(super) agent: Vec<String>,
    pub(super) prompt: Option<String>,
    pub(super) prompt_file: Option<PathBuf>,
    pub(super) resume: Option<String>,
    pub(super) name: Option<String>,
    pub(super) base: Option<String>,
    pub(super) verify: Option<String>,
    pub(super) verify_timeout: Option<u64>,
    pub(super) wait: bool,
    pub(super) require_all: bool,
    pub(super) plain: bool,
    pub(super) raw: bool,
    pub(super) ui: bool,
    pub(super) json: bool,
    pub(super) no_sandbox: bool,
    pub(super) unsafe_verify: bool,
    pub(super) unsafe_auto_approve: bool,
    pub(super) passthrough: Vec<String>,
}

struct LaunchedTask {
    id: String,
    agent: String,
    branch: String,
    path: PathBuf,
    port: u16,
    log_path: Option<PathBuf>,
    log_tracker: Option<LogTracker>,
}

#[derive(Serialize)]
struct LaunchedTaskJson<'a> {
    id: &'a str,
    agent: &'a str,
    branch: &'a str,
    path: &'a Path,
    port: u16,
    log_path: Option<&'a Path>,
}

struct LaunchFlags {
    disabled: bool,
    unsafe_verify: bool,
    append_log: bool,
}

struct PreparedLaunch {
    job: WorkerJob,
    lease: TaskLease,
    branch: String,
    port: u16,
}

struct ResolvedAgent {
    agent_id: String,
    command: CommandSpec,
}

pub(super) fn run(options: RunOptions) -> Result<()> {
    let shutdown = options.wait.then(SignalShutdown::new).transpose()?;
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let mut launched = dispatch(&ctx, &config, &options, shutdown.as_ref())?;
    if options.wait {
        return wait_for_tasks(
            &ctx,
            &mut launched,
            shutdown.as_ref(),
            options.plain && !options.raw,
            options.json,
            options.require_all,
        );
    }
    if options.ui {
        let focus = launched.first().map(|task| task.id.as_str());
        return dashboard(
            &ctx,
            config,
            focus,
            UiLaunchOptions {
                no_sandbox: options.no_sandbox,
                unsafe_verify: options.unsafe_verify,
                unsafe_auto_approve: options.unsafe_auto_approve,
            },
        );
    }
    if options.json {
        let payload: Vec<_> = launched
            .iter()
            .map(|task| LaunchedTaskJson {
                id: &task.id,
                agent: &task.agent,
                branch: &task.branch,
                path: &task.path,
                port: task.port,
                log_path: task.log_path.as_deref(),
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).context("Encoding launched tasks")?
        );
        return Ok(());
    }
    for task in &launched {
        println!(
            "Started {} agent={} branch={} port={}",
            task.id, task.agent, task.branch, task.port
        );
    }
    Ok(())
}

fn read_stdin_prompt() -> Result<String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .context("Reading prompt from stdin")?;
    Ok(text)
}

fn resolve_prompt(
    options: &RunOptions,
    shutdown: Option<&SignalShutdown>,
) -> Result<Option<String>> {
    let prompt = options.prompt.as_deref();
    let file = options.prompt_file.as_deref();
    // A restarted stdin or FIFO read may never see EOF. Keep the CLI responsive
    // to the first signal even before there is a task to stop.
    if cfg!(unix) && shutdown.is_some() && (prompt == Some("-") || file.is_some()) {
        use std::sync::mpsc::{self, RecvTimeoutError};
        let (tx, rx) = mpsc::channel();
        let source = file.unwrap_or(Path::new("-")).to_owned();
        let ui = options.ui;
        std::thread::Builder::new()
            .name("prompt-reader".into())
            .spawn(move || {
                let _ = tx.send(resolve_prompt_from(
                    None,
                    Some(&source),
                    ui,
                    read_stdin_prompt,
                ));
            })
            .context("Starting prompt reader")?;
        loop {
            check_shutdown(shutdown)?;
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(error) => return Err(error).context("Waiting for prompt reader"),
            }
        }
    }
    resolve_prompt_from(prompt, file, options.ui, read_stdin_prompt)
}

fn resolve_prompt_from(
    prompt: Option<&str>,
    prompt_file: Option<&Path>,
    ui: bool,
    read_stdin: impl FnOnce() -> Result<String>,
) -> Result<Option<String>> {
    let (text, source) = if prompt == Some("-") || prompt_file == Some(Path::new("-")) {
        if ui {
            bail!(
                "Cannot read prompt from stdin ('-') when --ui is enabled; pass --prompt-file <path> or -p <text> instead"
            );
        }
        (read_stdin()?, "Prompt from stdin".to_owned())
    } else if let Some(path) = prompt_file {
        let text = fs::read_to_string(path)
            .with_context(|| format!("Reading prompt file {}", path.display()))?;
        (text, format!("Prompt file {}", path.display()))
    } else {
        return Ok(prompt.map(str::to_owned));
    };
    if text.trim().is_empty() {
        bail!("{source} cannot be empty or whitespace-only");
    }
    if text.contains('\0') {
        bail!("{source} cannot contain NUL bytes");
    }
    Ok(Some(text))
}

struct AdapterPolicy<'a> {
    config: &'a CageConfig,
    prompt: Option<&'a str>,
    passthrough: &'a [String],
    tier: SandboxTier,
    effective_unsafe: bool,
    warned: bool,
}

impl<'a> AdapterPolicy<'a> {
    fn new(config: &'a CageConfig, options: &'a RunOptions, prompt: Option<&'a str>) -> Self {
        let disabled = options.no_sandbox || config.sandbox.disable;
        Self {
            config,
            prompt,
            passthrough: &options.passthrough,
            tier: create_driver(disabled).tier(),
            effective_unsafe: options.unsafe_auto_approve
                || config.sandbox.allow_unsafe_auto_approve,
            warned: false,
        }
    }
}

fn prepare_adapter_command(
    policy: &mut AdapterPolicy<'_>,
    agent: Option<&str>,
    resume_agent: Option<&str>,
) -> Result<ResolvedAgent> {
    let adapter = adapter::resolve_adapter(agent, policy.passthrough, policy.config)?;
    if adapter.id() != "generic" {
        let _ = adapter::require_prompt(adapter.id(), policy.prompt)?;
    }
    let auto_approve = adapter_auto_approve(
        adapter.id(),
        policy.tier,
        policy.effective_unsafe,
        &mut policy.warned,
    )?;
    let command = if resume_agent == Some(adapter.id()) {
        adapter.resume_command(policy.prompt, auto_approve, policy.passthrough)?
    } else {
        adapter.build_command(policy.prompt, auto_approve, policy.passthrough)?
    };
    Ok(ResolvedAgent {
        agent_id: adapter.id().to_owned(),
        command,
    })
}

fn resolve_agents(
    ctx: &RepoContext,
    config: &CageConfig,
    options: &RunOptions,
    prompt: Option<&str>,
) -> Result<Vec<ResolvedAgent>> {
    if options.agent.iter().any(|name| name.trim().is_empty()) {
        bail!("Specify at least one non-empty agent via -a/--agent");
    }
    let mut policy = AdapterPolicy::new(config, options, prompt);
    let count = options.agent.len().max(1);
    let mut resolved = Vec::with_capacity(count);
    for index in 0..count {
        let agent = options.agent.get(index).map(String::as_str);
        let agent = prepare_adapter_command(&mut policy, agent, None)?;
        // Preflight before creating any tasks. Resolve relative shims in the actual checkout.
        adapter::resolve::find_executable(&agent.command.program, &ctx.repo_root)?;
        resolved.push(agent);
    }

    Ok(resolved)
}

fn check_shutdown(shutdown: Option<&SignalShutdown>) -> Result<()> {
    if shutdown.is_some_and(SignalShutdown::interrupted) {
        bail!("Interrupted by signal");
    }
    Ok(())
}

fn dispatch(
    ctx: &RepoContext,
    config: &CageConfig,
    options: &RunOptions,
    shutdown: Option<&SignalShutdown>,
) -> Result<Vec<LaunchedTask>> {
    check_shutdown(shutdown)?;
    let prompt = resolve_prompt(options, shutdown);
    check_shutdown(shutdown)?;
    let resolved_prompt = prompt?;
    if let Some(id) = &options.resume {
        if options.agent.len() > 1 {
            bail!("--resume cannot be combined with multiple --agent values");
        }

        return dispatch_resume_with_shutdown(
            ctx,
            config,
            id,
            options,
            resolved_prompt.as_deref(),
            shutdown,
        )
        .map(|task| vec![task]);
    }
    let resolved = resolve_agents(ctx, config, options, resolved_prompt.as_deref())?;
    let disabled = options.no_sandbox || config.sandbox.disable;
    let verify = VerifyOptions::resolve(config, options.verify.clone(), options.verify_timeout)?;
    let mut existing = worktree::existing_task_ids(ctx)?;
    let ids = allocate_task_ids(&mut existing, options.name.as_deref(), &options.agent)?;
    let base_commit = git::run_git(
        &ctx.repo_root,
        &["rev-parse", options.base.as_deref().unwrap_or("HEAD")],
    )?;

    let single = resolved.len() == 1;
    let mut prepared = Vec::with_capacity(resolved.len());
    let mut created = Vec::new();

    for (id, agent) in ids.into_iter().zip(resolved) {
        let result = (|| {
            check_shutdown(shutdown)?;
            let (record, _, lease) = create_task_record(
                ctx,
                config,
                &id,
                &base_commit,
                Some(agent.agent_id),
                &verify,
            )?;
            created.push(id);
            check_shutdown(shutdown)?;
            PreparedLaunch::new(
                ctx,
                config,
                record,
                lease,
                agent.command,
                LaunchFlags {
                    disabled,
                    unsafe_verify: options.unsafe_verify,
                    append_log: false,
                },
            )
        })();
        match result {
            Ok(mut plan) => {
                if !single {
                    plan.job
                        .extra_env
                        .push(("CAGE_RACE_AGENT".into(), plan.job.agent_label.clone()));
                }
                prepared.push(plan);
            }
            Err(error) => {
                drop(prepared);
                return Err(rollback_created(ctx, &created, error));
            }
        }
    }
    let mut launched = Vec::with_capacity(prepared.len());
    let result = (|| -> Result<()> {
        for plan in prepared {
            check_shutdown(shutdown)?;
            launched.push(plan.launch(ctx, options.wait && single && !options.json)?);
            check_shutdown(shutdown)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        // The iterator has released every unlaunched lease. Keep interrupted
        // attempts inspectable, just as if the signal arrived in wait_for_tasks.
        let (started, pending) = created.split_at(launched.len());
        let interrupted = check_shutdown(shutdown).err();
        let stopped = stop_and_wait(ctx, started, Duration::from_secs(5));
        let rollback = if interrupted.is_some() || stopped.is_err() {
            pending
        } else {
            &created
        };
        let mut error = interrupted.unwrap_or(error);
        if let Err(stop) = stopped {
            error = error.context(format!("Could not stop launched tasks: {stop:#}"));
        }
        return Err(rollback_created(ctx, rollback, error));
    }
    Ok(launched)
}

impl PreparedLaunch {
    fn new(
        ctx: &RepoContext,
        config: &CageConfig,
        record: WorktreeRecord,
        lease: TaskLease,
        mut command: CommandSpec,
        flags: LaunchFlags,
    ) -> Result<Self> {
        adapter::resolve::resolve_executable(&mut command, &record.path)?;
        let policy = sandbox_policy(ctx, &record, config, &command, flags.disabled)?;
        let verify_sandbox = !flags.disabled
            && !flags.unsafe_verify
            && config.verify.as_ref().is_none_or(VerifyConfig::sandbox);
        let verify_extra_rw_paths = resolve_verify_extra_rw_paths(ctx, config)?;
        let task = record.task;
        let job = WorkerJob {
            id: task.id,
            agent_label: task.agent.context("Missing task agent")?,
            command,
            extra_env: Vec::new(),
            verify_cmd: record.verify_cmd,
            verify_timeout_secs: record.verify_timeout_secs,
            verify_sandbox,
            verify_extra_rw_paths,
            policy,
            persist_logs: config.persist_logs,
            max_log_bytes: config.max_log_bytes,
            scrollback: config.scrollback,
            append_log: flags.append_log,
        };
        Ok(Self {
            job,
            lease,
            branch: task.branch,
            port: task.port,
        })
    }

    fn launch(mut self, ctx: &RepoContext, stream: bool) -> Result<LaunchedTask> {
        let job = &mut self.job;
        let log_path = if job.persist_logs {
            Some(worktree::log_path(ctx, &job.id)?)
        } else {
            None
        };
        let log_tracker = if stream {
            match &log_path {
                Some(path) => Some(LogTracker::at_end(path)?),
                None => None,
            }
        } else {
            None
        };
        job.extra_env
            .push(("CAGE_PORT".into(), self.port.to_string()));
        job.extra_env.push(("CAGE_TASK_ID".into(), job.id.clone()));
        let job_path = worker::write_job(ctx, job)?;
        if let Err(error) = worker::launch_worker(ctx, &job_path, self.lease) {
            let _ = fs::remove_file(&job_path);
            return Err(error.context(format!("Starting worker for task '{}'", job.id)));
        }
        Ok(LaunchedTask {
            id: self.job.id,
            agent: self.job.agent_label,
            branch: self.branch,
            path: self.job.policy.worktree_path,
            port: self.port,
            log_path,
            log_tracker,
        })
    }
}

fn dispatch_resume(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    request: &RunOptions,
    prompt: Option<&str>,
) -> Result<LaunchedTask> {
    // Dashboard follow-ups are detached from the UI's signal lifetime.
    dispatch_resume_with_shutdown(ctx, config, id, request, prompt, None)
}

fn dispatch_resume_with_shutdown(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    request: &RunOptions,
    prompt: Option<&str>,
    shutdown: Option<&SignalShutdown>,
) -> Result<LaunchedTask> {
    check_shutdown(shutdown)?;
    let id = worktree::sanitize_id(id);
    worktree::load_metadata(ctx, &id)?.with_context(|| format!("Unknown task '{id}'"))?;
    let lease = worktree::acquire_launch_lease(ctx, &id)?;
    let mut record = worktree::load_resume_record(ctx, &id)?;
    let disabled = request.no_sandbox || config.sandbox.disable;
    let agent_arg = request
        .agent
        .first()
        .map(String::as_str)
        .or_else(|| record.agent.as_deref().filter(|name| *name != "generic"));
    if agent_arg.is_none() && request.passthrough.is_empty() {
        bail!(
            "Task '{id}' has no resumable agent. Use cage run -r {id} --agent <name> or cage run -r {id} -- <cmd...>"
        );
    }
    let has_run = record.has_run || record.last_exit_code.is_some() || record.killed;
    let resume_agent = has_run.then_some(record.agent.as_deref()).flatten();
    let mut policy = AdapterPolicy::new(config, request, prompt);
    let resolved = prepare_adapter_command(&mut policy, agent_arg, resume_agent)?;

    let verify = VerifyOptions::resolve(
        config,
        request.verify.clone().or(record.verify_cmd),
        request.verify_timeout.or(record.verify_timeout_secs),
    )?;
    record.task.agent = Some(resolved.agent_id);
    record.verify_cmd = verify.command;
    record.verify_timeout_secs = verify.timeout_secs;
    let plan = PreparedLaunch::new(
        ctx,
        config,
        record,
        lease,
        resolved.command,
        LaunchFlags {
            disabled,
            unsafe_verify: request.unsafe_verify,
            append_log: true,
        },
    )?;
    if let Err(error) = check_shutdown(shutdown) {
        // Still holding the launch lease. Only this attempt's temporary files
        // belong to us, never the resumed checkout.
        worktree::cleanup_task_tmp_dir(ctx, &id).context("Interrupted by signal")?;
        worktree::remove_stop_sentinel(ctx, &id).context("Interrupted by signal")?;
        return Err(error);
    }
    let task = plan.launch(ctx, request.wait && !request.json)?;
    stop_if_interrupted(ctx, &[id], shutdown)?;
    Ok(task)
}

fn stop_if_interrupted(
    ctx: &RepoContext,
    ids: &[String],
    shutdown: Option<&SignalShutdown>,
) -> Result<()> {
    if let Err(error) = check_shutdown(shutdown) {
        stop_and_wait(ctx, ids, Duration::from_secs(3)).context("Interrupted by signal")?;
        return Err(error);
    }
    Ok(())
}

fn adapter_auto_approve(
    adapter_id: &str,
    tier: SandboxTier,
    effective_unsafe: bool,
    warned: &mut bool,
) -> Result<bool> {
    if adapter_id == "generic" {
        return Ok(false);
    }
    if tier != SandboxTier::OsFilesystem && !effective_unsafe {
        bail!(
            "Agent adapter '{adapter_id}' needs auto-approval for non-interactive background execution without OS filesystem sandboxing. Pass --unsafe-auto-approve or set sandbox.allow_unsafe_auto_approve = true in .cage.toml (sandbox tier: {tier})"
        );
    }
    if tier != SandboxTier::OsFilesystem && effective_unsafe && !*warned {
        eprintln!(
            "Warning: enabling agent auto-approval without OS filesystem sandboxing (sandbox tier: {tier})"
        );
        *warned = true;
    }
    Ok(sandbox::should_auto_approve(tier, effective_unsafe))
}

#[derive(Default)]
pub(super) struct VerifyOptions {
    pub(super) command: Option<String>,
    pub(super) timeout_secs: Option<u64>,
}

impl VerifyOptions {
    pub(super) fn resolve(
        config: &CageConfig,
        command: Option<String>,
        seconds: Option<u64>,
    ) -> Result<Self> {
        let configured = config.verify.as_ref();
        let command = command.or_else(|| configured.and_then(|v| v.command()).map(str::to_owned));
        if command.as_deref().is_some_and(|cmd| cmd.trim().is_empty()) {
            bail!("Verification command must not be empty");
        }
        let timeout_secs = seconds.or_else(|| {
            command.as_ref().map(|_| {
                configured
                    .map(|v| v.timeout())
                    .unwrap_or(DEFAULT_VERIFY_TIMEOUT)
                    .as_secs()
            })
        });
        Ok(Self {
            command,
            timeout_secs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn verify_rejects_empty_commands_from_config_and_overrides() -> Result<()> {
        let repo = TempRepo::new()?;
        fs::write(repo.0.join(".cage.toml"), "verify = '    '")?;
        let config = CageConfig::load(&repo.0)?;
        assert!(VerifyOptions::resolve(&config, None, None).is_err());
        assert!(VerifyOptions::resolve(&config, Some("\t".into()), None).is_err());
        assert!(VerifyOptions::resolve(&config, Some("echo ok".into()), None).is_ok());
        Ok(())
    }

    #[test]
    fn resolve_prompt_handles_inline_file_stdin_and_errors() -> Result<()> {
        let repo = TempRepo::new()?;
        let file = repo.0.join("prompt.txt");
        fs::write(&file, "line 1\n你好 world\n")?;
        let blank = repo.0.join("blank.txt");
        fs::write(&blank, "  \r\n\t ")?;

        assert_eq!(
            resolve_prompt_from(None, None, false, || bail!("unexpected stdin"))?,
            None
        );
        assert_eq!(
            resolve_prompt_from(Some("inline"), None, true, || bail!("unexpected stdin"))?,
            Some("inline".into())
        );
        assert_eq!(
            resolve_prompt_from(None, Some(&file), true, || bail!("unexpected stdin"))?,
            Some("line 1\n你好 world\n".into())
        );
        assert_eq!(
            resolve_prompt_from(Some("-"), None, false, || Ok("from stdin\n".into()))?,
            Some("from stdin\n".into())
        );
        assert_eq!(
            resolve_prompt_from(None, Some(Path::new("-")), false, || Ok("file dash".into()))?,
            Some("file dash".into())
        );

        let err = resolve_prompt_from(Some("-"), None, true, || bail!("unexpected stdin"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("--ui"), "{err}");
        let err = resolve_prompt_from(None, Some(Path::new("-")), true, || {
            bail!("unexpected stdin")
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("--ui"), "{err}");

        let err = resolve_prompt_from(Some("-"), None, false, || Ok("  \n\t".into()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("empty or whitespace-only"), "{err}");
        let err = resolve_prompt_from(None, Some(&blank), false, || bail!("unexpected stdin"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("empty or whitespace-only"), "{err}");
        assert!(
            resolve_prompt_from(Some("-"), None, false, || Ok("before\0after".into())).is_err()
        );
        let missing = repo.0.join("missing.txt");
        assert!(resolve_prompt_from(None, Some(&missing), false, || Ok(String::new())).is_err());
        Ok(())
    }
}

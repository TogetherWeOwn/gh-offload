use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

#[cfg(unix)]
use crate::actions::public_run;
use crate::actions::{PublicOutputs, init};
use crate::journal::Id;
use crate::output::{Error, Format};
use crate::request::{
    Argv, CommitSha, Operation, Provider, Publication, ReadMode, Repository, RepositoryError,
    Request, Target,
};
use crate::snapshot::{self, Name, Selector};

pub(crate) const HELP: &str =
    "gh-offload previews and submits GitHub Actions requests and retrieves their results.

Usage
  gh-offload private preview < task.json
  gh-offload private submit --approve APPROVAL < task.json
  gh-offload private status REQUEST_ID
  gh-offload private bind REQUEST_ID
  gh-offload private events REQUEST_ID [--after SEQUENCE]
  gh-offload private checkpoint REQUEST_ID --output DIRECTORY
  gh-offload private recover REQUEST_ID --output DIRECTORY
  gh-offload doctor [--repo OWNER/PROJECT [--sha FULL_COMMIT]]
  gh-offload source inspect --sha FULL_SHA [--json]  (offline, trusted Git worktree only)
  gh-offload init --repo OWNER/PROJECT [--dry-run | --open-pr [--approve APPROVAL] | --setup-status]
  gh-offload run --dry-run --repo OWNER/PROJECT --sha FULL_COMMIT [--public]
    [--public-output RELATIVE_FILE]... [--snapshot NAME|sha256:DIGEST] -- PROGRAM [ARG...]
  gh-offload run --public --disposable --detach --repo OWNER/PROJECT --sha FULL_COMMIT
    [--snapshot NAME|sha256:DIGEST --approve-snapshot sha256:DIGEST]
    [--public-output RELATIVE_FILE]... [--github-app-installation] [--request-id REQUEST_ID] -- PROGRAM [ARG...]  (Unix)
  gh-offload batch --manifest FILE --public --disposable --ceiling N
    [--headroom N] [--timeout SECONDS] [--dry-run] [--json]  (Unix)
  gh-offload snapshot create NAME --from FILE [--repo OWNER/PROJECT]
  gh-offload snapshot list [--repo OWNER/PROJECT]
  gh-offload snapshot show NAME|sha256:DIGEST [--repo OWNER/PROJECT]
  gh-offload snapshot remove NAME [--repo OWNER/PROJECT]
  gh-offload agent --provider PROVIDER --repo OWNER/PROJECT [--sha FULL_COMMIT]
  gh-offload claude-smoke --dry-run
  gh-offload claude-smoke --render-workflow
  gh-offload agent --provider codex --stdio --repo OWNER/PROJECT --sha FULL_COMMIT
    --public --disposable [--github-app-installation] --request-id REQUEST_ID -- PROGRAM [ARG...]  (Unix)
  gh-offload agent --provider codex --repo OWNER/PROJECT --public [--sha FULL_COMMIT | --ref REF]
    [--model MODEL] [--fast] [--effort LEVEL] [--timeout MINUTES] [--via OWNER/PROJECT] [--detach]
    (--prompt-stdin | -- PROMPT WORDS...)  (Linux and macOS)
  gh-offload status REQUEST_ID [--offline | --refresh]  (Unix)
  gh-offload wait REQUEST_ID [--timeout SECONDS]  (Unix)
  gh-offload cancel REQUEST_ID [--ack-run-scope]  (Unix)
  gh-offload logs REQUEST_ID  (Unix, delayed public job logs)
  gh-offload fetch REQUEST_ID [--output DIRECTORY]  (Linux and macOS)

Options
  --offline          Skip GitHub and all credential reads
  --refresh          Read the saved Actions attempt and its jobs
  --open-pr          Inspect setup or request a draft setup PR with --approve (Unix writes)
  --approve          Approve the exact preview. Public setup can trigger ordinary CI.
  --setup-status     Read the recorded setup request and check GitHub for its PR
  --json             Write one versioned result
  --jsonl            Write a result event and any wait progress
  --public           Approve publication of the command, arguments, and all task output
  --approve-snapshot Approve publication and execution of this exact resolved recipe
  --public-output    Publish one exact checkout file's name and contents. Repeat up to 8 times.
  --disposable       Confirm the task needs no secrets, lasting changes, or private recovery
  --detach           Return the submission state without waiting for the task
  --stdio            Serve a Codex GitHub Actions tool for one approved public command
  --github-app-installation  Use a dedicated installation token and trusted launcher grant
  --request-id       Use a caller-supplied ID. An existing ID is only looked up.
  --output           Choose a fresh directory. Required for disposable checks.
  --timeout          wait and batch accept 1 to 3600 seconds (default 300). Codex accepts 5 to 300 minutes (default 60).
  --ack-run-scope    Authorize cancellation of the entire GitHub Actions run
  --model MODEL      Select the Codex model for this task
  --fast             Request Fast mode for this task with --model gpt-6.3-astra
  --effort LEVEL     Codex reasoning effort: low, medium, high, xhigh, max, ultra, persistent
  --help             Show this help
  --version          Show the version

Snapshot commands and previews that select a snapshot are offline.
Codex --stdio keeps control and sign-in local.
Codex publishes the prompt, reply and patch in the target repository.
--via overrides GH_OFFLOAD_AGENT_REPO. If specified, it must match --repo.
Private commands are experimental on Linux and macOS. Use synthetic fixtures only.
The claude-code and antigravity providers only explain refusals.
All other operations require a future release.";

pub(crate) enum Invocation {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Protected(crate::actions::protected::Command),
    SourceInspect(CommitSha),
    Inspect(Request),
    PreviewClaudeSmoke,
    RenderClaudeSmoke,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Codex(crate::actions::codex::Request),
    #[cfg(unix)]
    Dispatch(public_run::Request),
    #[cfg(unix)]
    Batch(crate::actions::batch::Request),
    #[cfg(unix)]
    AgentTool(crate::agent::Task),
    Init(init::Request),
    Status {
        request_id: Id,
        mode: crate::status::Mode,
    },
    Wait {
        request_id: Id,
        #[cfg(unix)]
        timeout: std::time::Duration,
    },
    Cancel {
        request_id: Id,
        #[cfg(unix)]
        ack_run_scope: bool,
    },
    Logs {
        request_id: Id,
    },
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Fetch {
        request_id: Id,
        output: Option<PathBuf>,
    },
    Snapshot {
        operation: snapshot::Operation,
        repo: Option<Repository>,
    },
    Help,
    Version,
}

pub(crate) fn parse(mut args: Vec<OsString>) -> (Format, Result<Invocation, Error>) {
    let tail = args.iter().position(|arg| arg == "--").map(|index| {
        let tail = args.split_off(index + 1);
        args.pop();
        tail
    });
    let mut formats = args.iter().filter_map(|arg| match arg.to_str() {
        Some("--json") => Some(Format::Json),
        Some("--jsonl") => Some(Format::Jsonl),
        _ => None,
    });
    let format = formats.next().unwrap_or(Format::Terminal);
    if formats.next().is_some() {
        return (format, Err(Error::OutputFormatConflict));
    }
    args.retain(|arg| arg != "--json" && arg != "--jsonl");
    let request = parse_request(args, tail, &format);
    #[cfg(unix)]
    if !matches!(format, Format::Terminal) && matches!(request, Ok(Invocation::AgentTool(_))) {
        return (format, Err(Error::OutputFormatConflict));
    }
    (format, request)
}

#[derive(Default)]
struct Options {
    repo: Option<Repository>,
    sha: Option<CommitSha>,
    provider: Option<Provider>,
    snapshot: Option<Selector>,
    approve_snapshot: Option<snapshot::Digest>,
    offline: bool,
    refresh: bool,
    dry_run: bool,
    open_pr: bool,
    approve: Option<String>,
    setup_status: bool,
    public: bool,
    public_outputs: Vec<String>,
    disposable: bool,
    detach: bool,
    dispatch_id: Option<Id>,
    prompt_stdin: bool,
    stdio: bool,
    github_app: bool,
    reference: Option<String>,
    model: Option<String>,
    fast: bool,
    effort: Option<String>,
    via: Option<Repository>,
    timeout: Option<String>,
    ack_run_scope: bool,
    output: Option<PathBuf>,
}

fn parse_request(
    args: Vec<OsString>,
    tail: Option<Vec<OsString>>,
    format: &Format,
) -> Result<Invocation, Error> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") || (args.is_empty() && tail.is_none())
    {
        return Ok(Invocation::Help);
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        return Ok(Invocation::Version);
    }
    if args.first().is_some_and(|arg| arg == "claude-smoke") {
        return match (args.as_slice(), tail) {
            ([_, option], None) if option == "--dry-run" => Ok(Invocation::PreviewClaudeSmoke),
            ([_, option], None)
                if option == "--render-workflow" && matches!(format, Format::Terminal) =>
            {
                Ok(Invocation::RenderClaudeSmoke)
            }
            _ => Err(Error::InvalidOption),
        };
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if args.first().is_some_and(|arg| arg == "private") && tail.is_none() {
        return crate::actions::protected::parse(&args[1..]).map(Invocation::Protected);
    }
    if args.first().is_some_and(|arg| arg == "source") {
        if tail.is_some() {
            return Err(Error::InvalidOption);
        }
        return crate::source::parse(&args[1..]).map(Invocation::SourceInspect);
    }
    if let Some(index) = args.iter().position(|arg| arg != "--offline")
        && args[index] == "snapshot"
    {
        if tail.is_some() {
            return Err(Error::InvalidOption);
        }
        if index > 1 {
            return Err(Error::DuplicateOption);
        }
        return parse_snapshot(args.into_iter().skip(index + 1), index == 1);
    }
    #[cfg(unix)]
    if let Some(index) = args.iter().position(|arg| arg != "--offline")
        && args[index] == "batch"
    {
        if tail.is_some() || index > 1 {
            return Err(Error::InvalidOption);
        }
        return parse_batch(args.into_iter().skip(index + 1), index == 1);
    }
    let mut options = Options::default();
    let mut command = None;
    let mut request_id = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_str().ok_or(Error::InvalidOption)?;
        let (flag, inline) = match text.split_once('=') {
            Some(parts) if text.starts_with("--") => (parts.0, Some(parts.1)),
            _ => (text, None),
        };
        match flag {
            "--repo" => {
                let value = inline_or_next(inline, &mut args)?;
                let repo = repository(&value)?;
                options.repo = Some(once(options.repo, repo)?);
            }
            "--sha" => {
                let value = inline_or_next(inline, &mut args)?;
                let sha = CommitSha::parse(&value).ok_or(Error::FullCommitRequired)?;
                options.sha = Some(once(options.sha, sha)?);
            }
            "--provider" => {
                let value = inline_or_next(inline, &mut args)?;
                let provider = Provider::parse(&value).ok_or(Error::ProviderRequired)?;
                options.provider = Some(once(options.provider, provider)?);
            }
            "--offline" => set_flag(&mut options.offline, inline)?,
            "--refresh" => set_flag(&mut options.refresh, inline)?,
            "--ack-run-scope" => set_flag(&mut options.ack_run_scope, inline)?,
            "--output" => {
                let value = inline
                    .map(OsString::from)
                    .or_else(|| args.next())
                    .filter(|value| {
                        !value.is_empty()
                            && (inline.is_some() || !value.to_string_lossy().starts_with('-'))
                    })
                    .ok_or(Error::OptionValueRequired)?;
                options.output = Some(once(options.output, PathBuf::from(value))?);
            }
            "--timeout" => {
                options.timeout = Some(once(options.timeout, inline_or_next(inline, &mut args)?)?)
            }
            "--ref" => {
                options.reference =
                    Some(once(options.reference, inline_or_next(inline, &mut args)?)?)
            }
            "--model" => {
                options.model = Some(once(options.model, inline_or_next(inline, &mut args)?)?)
            }
            "--fast" => set_flag(&mut options.fast, inline)?,
            "--effort" => {
                let value = inline_or_next(inline, &mut args)?;
                if !matches!(
                    value.as_str(),
                    "low" | "medium" | "high" | "xhigh" | "max" | "ultra" | "persistent"
                ) {
                    return Err(Error::InvalidAgentEffort);
                }
                options.effort = Some(once(options.effort, value)?);
            }
            "--via" => {
                options.via = Some(once(
                    options.via,
                    repository(&inline_or_next(inline, &mut args)?)?,
                )?)
            }
            "--dry-run" => set_flag(&mut options.dry_run, inline)?,
            "--open-pr" => set_flag(&mut options.open_pr, inline)?,
            "--approve" => {
                let value = inline_or_next(inline, &mut args)?;
                options.approve = Some(once(options.approve, value)?);
            }
            "--setup-status" => set_flag(&mut options.setup_status, inline)?,
            "--public" => set_flag(&mut options.public, inline)?,
            "--public-output" => options
                .public_outputs
                .push(inline_or_next(inline, &mut args)?),
            "--disposable" => set_flag(&mut options.disposable, inline)?,
            "--detach" => set_flag(&mut options.detach, inline)?,
            "--request-id" => {
                let value = inline_or_next(inline, &mut args)?;
                options.dispatch_id = Some(once(options.dispatch_id, parse_id(&value)?)?);
            }
            "--prompt-stdin" => set_flag(&mut options.prompt_stdin, inline)?,
            "--stdio" => set_flag(&mut options.stdio, inline)?,
            "--github-app-installation" => set_flag(&mut options.github_app, inline)?,
            "--snapshot" => {
                let value = inline_or_next(inline, &mut args)?;
                options.snapshot = Some(once(options.snapshot, Selector::parse(&value)?)?);
            }
            "--approve-snapshot" => {
                let value = inline_or_next(inline, &mut args)?;
                let digest = snapshot::Digest::parse(&value)
                    .ok_or(snapshot::Error::InvalidSnapshotDigest)?;
                options.approve_snapshot = Some(once(options.approve_snapshot, digest)?);
            }
            "--from-checkpoint" => return Err(Error::Unavailable),
            "doctor" | "init" | "run" | "agent" | "status" | "wait" | "cancel" | "logs"
            | "fetch"
                if command.is_none() =>
            {
                command = Some(arg);
            }
            "snapshot" | "checkpoint" | "fetch" | "recover" | "batch" if command.is_none() => {
                return Err(Error::Unavailable);
            }
            value
                if matches!(
                    command.as_deref().and_then(OsStr::to_str),
                    Some("status" | "wait" | "cancel" | "logs" | "fetch")
                ) && !value.starts_with('-') =>
            {
                request_id = Some(once(request_id, parse_id(value)?)?);
            }
            _ => return Err(Error::InvalidOption),
        }
    }

    let mode = if options.offline {
        ReadMode::Offline
    } else {
        ReadMode::Online
    };
    let publication = if options.public {
        Publication::PublicAcknowledged
    } else {
        Publication::Protected
    };
    let command = command.as_deref().and_then(OsStr::to_str);
    if options.approve_snapshot.is_some()
        && (command != Some("run") || options.snapshot.is_none() || !options.detach)
    {
        return Err(Error::InvalidOption);
    }
    if !options.public_outputs.is_empty()
        && (command != Some("run")
            || !options.public
            || (options.snapshot.is_some() && !options.detach))
    {
        return Err(Error::PublicOutputOptInRequired);
    }
    if options.refresh && (command != Some("status") || options.offline) {
        return Err(Error::InvalidOption);
    }
    if options.output.is_some() && command != Some("fetch") {
        return Err(Error::InvalidOption);
    }
    if command == Some("agent") && options.snapshot.is_some() {
        return Err(Error::Unavailable);
    }
    if command == Some("agent") && options.provider == Some(Provider::Codex) && !options.stdio {
        return parse_codex(options, tail);
    }
    if options.reference.is_some()
        || options.model.is_some()
        || options.fast
        || options.effort.is_some()
        || options.via.is_some()
        || (options.timeout.is_some() && command != Some("wait"))
    {
        return Err(Error::InvalidOption);
    }
    if options.ack_run_scope && command != Some("cancel") {
        return Err(Error::InvalidOption);
    }
    if options.stdio {
        if command != Some("agent") {
            return Err(Error::InvalidOption);
        }
        return parse_agent_tool(options, tail);
    }
    if options.detach || options.disposable || options.dispatch_id.is_some() {
        if command != Some("run") || options.dry_run {
            return Err(Error::InvalidOption);
        }
        return parse_dispatch(options, mode, tail);
    }
    if options.github_app {
        return Err(Error::InvalidOption);
    }
    if command == Some("init") {
        return parse_init(options, mode, tail.is_none());
    }
    if options.open_pr || options.approve.is_some() || options.setup_status {
        return Err(Error::InvalidOption);
    }
    let operation = match command {
        Some(command @ ("status" | "wait" | "cancel" | "logs" | "fetch"))
            if tail.is_none()
                && !options.dry_run
                && !options.public
                && !options.prompt_stdin
                && options.provider.is_none()
                && options.repo.is_none()
                && options.sha.is_none()
                && options.snapshot.is_none() =>
        {
            let request_id = request_id.ok_or(Error::InvalidRequestId)?;
            if options.offline && command != "status" {
                return Err(Error::InvalidOption);
            }
            return match command {
                "cancel" => Ok(Invocation::Cancel {
                    request_id,
                    #[cfg(unix)]
                    ack_run_scope: options.ack_run_scope,
                }),
                "logs" => Ok(Invocation::Logs { request_id }),
                "fetch" => {
                    let output = options.output;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    {
                        Ok(Invocation::Fetch { request_id, output })
                    }
                    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                    {
                        output.ok_or(Error::OptionValueRequired)?;
                        Err(Error::Unavailable)
                    }
                }
                "wait" => {
                    let seconds =
                        bounded_number(options.timeout.as_deref().unwrap_or("300"), 1..=3600)
                            .ok_or(Error::InvalidWaitTimeout)?;
                    #[cfg(not(unix))]
                    let _ = seconds;
                    Ok(Invocation::Wait {
                        request_id,
                        #[cfg(unix)]
                        timeout: std::time::Duration::from_secs(seconds),
                    })
                }
                _ => Ok(Invocation::Status {
                    request_id,
                    mode: if options.refresh {
                        crate::status::Mode::Refresh
                    } else if options.offline {
                        crate::status::Mode::Offline
                    } else {
                        crate::status::Mode::Online
                    },
                }),
            };
        }
        Some("doctor")
            if tail.is_none()
                && !options.dry_run
                && !options.public
                && !options.prompt_stdin
                && options.provider.is_none()
                && options.snapshot.is_none() =>
        {
            if options.sha.is_some() && options.repo.is_none() {
                return Err(Error::SourceDecisionRequired);
            }
            Operation::Doctor(options.repo.map(|repo| Target {
                repo,
                sha: options.sha,
            }))
        }
        Some("run") if !options.dry_run => return Err(Error::Unavailable),
        Some("run") if options.provider.is_none() && !options.prompt_stdin => Operation::Run {
            repo: options.repo.ok_or(Error::SourceDecisionRequired)?,
            sha: options.sha.ok_or(Error::FullCommitRequired)?,
            argv: tail.and_then(Argv::new).ok_or(Error::CommandRequired)?,
            publication,
            snapshot: options.snapshot,
            public_outputs: parse_public_outputs(options.public_outputs)?,
        },
        Some("agent") if tail.is_none() => Operation::Agent {
            provider: options.provider.ok_or(Error::ProviderRequired)?,
            target: Target {
                repo: options.repo.ok_or(Error::SourceDecisionRequired)?,
                sha: options.sha,
            },
            publication,
        },
        _ => return Err(Error::InvalidOption),
    };
    Ok(Invocation::Inspect(Request { mode, operation }))
}

fn parse_agent_tool(options: Options, tail: Option<Vec<OsString>>) -> Result<Invocation, Error> {
    if options.provider != Some(Provider::Codex) {
        return Err(Error::AgentToolProvider);
    }
    if !(options.public && options.disposable) {
        return Err(Error::AgentToolOptInRequired);
    }
    if options.offline
        || options.dry_run
        || options.detach
        || options.snapshot.is_some()
        || options.prompt_stdin
        || options.open_pr
        || options.approve.is_some()
        || options.setup_status
    {
        return Err(Error::InvalidOption);
    }
    let repo = options.repo.ok_or(Error::SourceDecisionRequired)?;
    let sha = options.sha.ok_or(Error::FullCommitRequired)?;
    let id = options.dispatch_id.ok_or(Error::InvalidRequestId)?;
    let argv = tail.and_then(Argv::new).ok_or(Error::CommandRequired)?;
    #[cfg(unix)]
    return Ok(Invocation::AgentTool(crate::agent::Task::new(
        id,
        public_run::Command::new(repo, sha, argv, None, options.github_app)?,
    )));
    #[cfg(not(unix))]
    {
        let _ = (id, repo, sha, argv);
        Err(Error::JournalUnsupported)
    }
}

fn bounded_number(value: &str, range: std::ops::RangeInclusive<u64>) -> Option<u64> {
    value
        .parse()
        .ok()
        .filter(|n| range.contains(n) && value.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_codex(options: Options, tail: Option<Vec<OsString>>) -> Result<Invocation, Error> {
    if options.fast && options.model.as_deref() != Some("gpt-6.3-astra") {
        return Err(Error::InvalidAgentFastModel);
    }
    if options.dry_run
        || options.github_app
        || options.disposable
        || options.dispatch_id.is_some()
        || options.open_pr
        || options.approve.is_some()
        || options.setup_status
        || options.ack_run_scope
        || (options.sha.is_some() && options.reference.is_some())
        || options.reference.as_deref() == Some("")
        || options.model.as_deref() == Some("")
    {
        return Err(Error::InvalidOption);
    }
    let repo = options.repo.ok_or(Error::SourceDecisionRequired)?;
    if !options.public {
        if options.offline {
            return Ok(Invocation::Inspect(Request {
                mode: ReadMode::Offline,
                operation: Operation::Agent {
                    provider: Provider::Codex,
                    target: Target {
                        repo,
                        sha: options.sha,
                    },
                    publication: Publication::Protected,
                },
            }));
        }
        return Err(Error::AgentPublicRequired);
    }
    let minutes = bounded_number(options.timeout.as_deref().unwrap_or("60"), 5..=300)
        .ok_or(Error::InvalidAgentTimeout)?;
    let valid = |text: &str, limit, extra: &str| {
        text.len() <= limit
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    let reference = options
        .sha
        .map(|sha| sha.as_str().to_owned())
        .or(options.reference)
        .unwrap_or_default();
    let model = options.model.unwrap_or_default();
    if !valid(&reference, 200, "._/@-") || !valid(&model, 80, "._:-") {
        return Err(Error::InvalidOption);
    }
    let prompt = match (options.prompt_stdin, tail) {
        (true, None) => None,
        (false, Some(words)) => {
            let text = words
                .into_iter()
                .map(OsString::into_string)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| Error::AgentPromptRequired)?
                .join(" ");
            if text.trim().is_empty() {
                return Err(Error::AgentPromptRequired);
            }
            Some(text)
        }
        _ => return Err(Error::AgentPromptRequired),
    };
    if options.offline {
        return Err(Error::AgentOffline);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let via = match options.via {
            Some(repo) => Some(repo),
            None => match std::env::var("GH_OFFLOAD_AGENT_REPO") {
                Ok(value) => Some(repository(&value)?),
                Err(std::env::VarError::NotPresent) => None,
                Err(_) => return Err(Error::InvalidOption),
            },
        };
        if via.is_some_and(|host| !host.matches(repo.as_str())) {
            return Err(Error::AgentRepositoryMismatch);
        }
        Ok(Invocation::Codex(crate::actions::codex::Request {
            repo,
            reference,
            model,
            fast: options.fast,
            effort: options.effort.unwrap_or_default(),
            minutes,
            prompt,
            detach: options.detach,
        }))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (repo, minutes, prompt);
        Err(Error::Unavailable)
    }
}

fn parse_dispatch(
    options: Options,
    mode: ReadMode,
    tail: Option<Vec<OsString>>,
) -> Result<Invocation, Error> {
    if !(options.public && options.disposable && options.detach) {
        return Err(Error::PublicDispatchOptInRequired);
    }
    if options.provider.is_some()
        || options.prompt_stdin
        || options.open_pr
        || options.approve.is_some()
        || options.setup_status
    {
        return Err(Error::InvalidOption);
    }
    let repo = options.repo.ok_or(Error::SourceDecisionRequired)?;
    let sha = options.sha.ok_or(Error::FullCommitRequired)?;
    let argv = tail.and_then(Argv::new).ok_or(Error::CommandRequired)?;
    let public_outputs = parse_public_outputs(options.public_outputs)?;
    let snapshot = match options.snapshot {
        Some(selector) => Some((
            selector,
            options
                .approve_snapshot
                .ok_or(snapshot::Error::SnapshotApprovalRequired)?,
        )),
        None => None,
    };
    #[cfg(unix)]
    return Ok(Invocation::Dispatch(public_run::Request {
        repo,
        sha,
        argv,
        id: options.dispatch_id,
        mode,
        public_outputs,
        snapshot,
        github_app: options.github_app,
    }));
    #[cfg(not(unix))]
    {
        let _ = (repo, sha, argv, mode, public_outputs, snapshot);
        Err(Error::JournalUnsupported)
    }
}

fn parse_public_outputs(paths: Vec<String>) -> Result<Option<PublicOutputs>, Error> {
    if paths.is_empty() {
        return Ok(None);
    }
    PublicOutputs::new(paths)
        .map(Some)
        .map_err(|_| Error::InvalidPublicOutput)
}

pub(crate) fn parse_id(text: &str) -> Result<Id, Error> {
    text.strip_prefix("req_")
        .unwrap_or(text)
        .parse()
        .map_err(|_| Error::InvalidRequestId)
}

fn parse_init(options: Options, mode: ReadMode, no_tail: bool) -> Result<Invocation, Error> {
    if !no_tail
        || options.sha.is_some()
        || options.provider.is_some()
        || options.snapshot.is_some()
        || options.public
        || options.prompt_stdin
        || ((options.open_pr || options.setup_status) && (options.offline || options.dry_run))
        || (options.open_pr && options.setup_status)
        || (options.approve.is_some() && !options.open_pr)
    {
        return Err(Error::InvalidOption);
    }
    Ok(Invocation::Init(init::Request {
        repo: options.repo.ok_or(Error::SourceDecisionRequired)?,
        mode,
        intent: if let Some(approval) = options.approve {
            if !init::valid_approval(&approval) {
                return Err(Error::InvalidSetupApproval);
            }
            init::Intent::Approved(approval)
        } else if options.setup_status {
            init::Intent::Status
        } else if options.open_pr {
            init::Intent::OpenPullRequest
        } else {
            init::Intent::Preview
        },
    }))
}

fn repository(value: &str) -> Result<Repository, Error> {
    Repository::parse(value).map_err(|error| match error {
        RepositoryError::UnsupportedHost => Error::UnsupportedHost,
        RepositoryError::InvalidName => Error::SourceDecisionRequired,
    })
}

#[cfg(unix)]
fn parse_batch(
    mut args: impl Iterator<Item = OsString>,
    mut offline: bool,
) -> Result<Invocation, Error> {
    use crate::actions::batch::{MAX_TASKS, Request};

    let (mut public, mut disposable, mut dry_run) = (false, false, false);
    let (mut manifest, mut ceiling, mut headroom, mut seconds) = (None, None, None, None);
    while let Some(arg) = args.next() {
        let text = arg.to_str().ok_or(Error::InvalidOption)?;
        let (flag, inline) = text
            .split_once('=')
            .map_or((text, None), |(k, v)| (k, Some(v)));
        match flag {
            "--public" => set_flag(&mut public, inline)?,
            "--disposable" => set_flag(&mut disposable, inline)?,
            "--dry-run" => set_flag(&mut dry_run, inline)?,
            "--offline" => set_flag(&mut offline, inline)?,
            "--manifest" => manifest = Some(once(manifest, inline_or_next(inline, &mut args)?)?),
            "--ceiling" => ceiling = Some(once(ceiling, inline_or_next(inline, &mut args)?)?),
            "--headroom" => headroom = Some(once(headroom, inline_or_next(inline, &mut args)?)?),
            "--timeout" => seconds = Some(once(seconds, inline_or_next(inline, &mut args)?)?),
            _ => return Err(Error::InvalidOption),
        }
    }
    if !public || !disposable || (offline && !dry_run) {
        return Err(Error::BatchOptInRequired);
    }
    let ceiling = ceiling
        .as_deref()
        .and_then(|n| bounded_number(n, 1..=MAX_TASKS as u64))
        .ok_or(Error::InvalidBatchCapacity)?;
    let headroom = bounded_number(headroom.as_deref().unwrap_or("0"), 0..=ceiling - 1)
        .ok_or(Error::InvalidBatchCapacity)?;
    let seconds = bounded_number(seconds.as_deref().unwrap_or("300"), 1..=3600)
        .ok_or(Error::InvalidWaitTimeout)?;
    Ok(Invocation::Batch(Request {
        manifest: manifest
            .filter(|path| !path.is_empty())
            .ok_or(Error::OptionValueRequired)?
            .into(),
        ceiling: ceiling as usize,
        headroom: headroom as usize,
        timeout: std::time::Duration::from_secs(seconds),
        dry_run,
    }))
}

fn parse_snapshot(
    mut args: impl Iterator<Item = OsString>,
    mut offline: bool,
) -> Result<Invocation, Error> {
    let verb = args.next().ok_or(Error::InvalidOption)?;
    let mut repo = None;
    let mut from = None;
    let mut selector = None;
    while let Some(arg) = args.next() {
        let text = arg.to_str().ok_or(Error::InvalidOption)?;
        let (flag, inline) = text
            .split_once('=')
            .map_or((text, None), |(flag, value)| (flag, Some(value)));
        match flag {
            "--repo" => {
                let value = inline_or_next(inline, &mut args)?;
                repo = Some(once(repo, repository(&value)?)?);
            }
            "--from" => {
                let value = if let Some(value) = inline {
                    OsString::from(value)
                } else {
                    args.next()
                        .filter(|value| !value.to_string_lossy().starts_with("--"))
                        .ok_or(Error::OptionValueRequired)?
                };
                if value.is_empty() {
                    return Err(Error::OptionValueRequired);
                }
                from = Some(once(from, PathBuf::from(value))?);
            }
            "--offline" => set_flag(&mut offline, inline)?,
            _ if !text.starts_with('-') => selector = Some(once(selector, text.to_owned())?),
            _ => return Err(Error::InvalidOption),
        }
    }
    let operation = match (verb.to_str(), selector, from) {
        (Some("create"), Some(name), Some(from)) => snapshot::Operation::Create {
            name: Name::parse(&name)?,
            from,
        },
        (Some("create"), Some(_), None) => return Err(Error::OptionValueRequired),
        (Some("list"), None, None) => snapshot::Operation::List,
        (Some("show"), Some(selector), None) => {
            snapshot::Operation::Show(Selector::parse(&selector)?)
        }
        (Some("remove"), Some(name), None) => snapshot::Operation::Remove(Name::parse(&name)?),
        _ => return Err(Error::InvalidOption),
    };
    Ok(Invocation::Snapshot { operation, repo })
}

fn inline_or_next(
    inline: Option<&str>,
    args: &mut impl Iterator<Item = OsString>,
) -> Result<String, Error> {
    match inline {
        Some(value) => Ok(value.to_owned()),
        None => args
            .next()
            .and_then(|value| value.into_string().ok())
            .filter(|value| !value.starts_with("--"))
            .ok_or(Error::OptionValueRequired),
    }
}

fn once<T>(previous: Option<T>, value: T) -> Result<T, Error> {
    if previous.is_some() {
        Err(Error::DuplicateOption)
    } else {
        Ok(value)
    }
}

fn set_flag(flag: &mut bool, inline: Option<&str>) -> Result<(), Error> {
    if inline.is_some() {
        return Err(Error::InvalidOption);
    }
    *flag = once(flag.then_some(true), true)?;
    Ok(())
}

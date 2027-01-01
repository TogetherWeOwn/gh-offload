pub mod actions;
#[cfg(unix)]
mod agent;
mod agents;
mod cli;
mod github;
pub mod journal;
mod output;
mod policy;
mod request;
pub mod result;
mod snapshot;
mod source;
mod status;
#[cfg(unix)]
mod wait;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use actions::codex::{self, Action};

use std::ffi::OsString;
use std::io::{self, Write};

pub fn run(args: impl IntoIterator<Item = OsString>, stdout: &mut impl Write) -> io::Result<u8> {
    run_with_progress(args, stdout, &mut io::stderr())
}

fn run_with_progress(
    args: impl IntoIterator<Item = OsString>,
    stdout: &mut impl Write,
    _progress: &mut impl Write,
) -> io::Result<u8> {
    let (format, invocation) = cli::parse(args.into_iter().collect());
    let record = match invocation {
        Ok(cli::Invocation::RenderClaudeSmoke) => {
            stdout.write_all(agents::render_claude_smoke().as_bytes())?;
            return Ok(0);
        }
        Ok(cli::Invocation::PreviewClaudeSmoke) => output::Record::claude_smoke(),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Ok(cli::Invocation::Protected(command)) => {
            return actions::protected::run(command, io::stdin().lock(), stdout, _progress, format);
        }
        Ok(cli::Invocation::SourceInspect(sha)) => return source::run(sha, format, stdout),
        Ok(cli::Invocation::Inspect(request)) => match policy::prepare(request) {
            Ok(prepared) => output::Record::prepared(prepared),
            Err(error) => output::Record::error(error),
        },
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Ok(cli::Invocation::Codex(request)) => {
            return codex::submit(request, io::stdin(), format, stdout, _progress);
        }
        Ok(cli::Invocation::Status { request_id, mode }) => {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(saved) = codex::load(request_id) {
                if matches!(mode, status::Mode::Offline) {
                    let record = saved.offline();
                    output::write(stdout, format, &record)?;
                    return Ok(record.code());
                }
                return saved.run(Action::Status, format, stdout, _progress);
            }
            status::inspect(request_id, mode)
        }
        #[cfg(unix)]
        Ok(cli::Invocation::Logs { request_id }) => actions::logs::read(request_id),
        #[cfg(not(unix))]
        Ok(cli::Invocation::Logs { request_id }) => {
            output::Record::status_error(request_id, None, output::Error::JournalUnsupported, None)
                .into_logs()
        }
        #[cfg(unix)]
        Ok(cli::Invocation::Wait {
            request_id,
            timeout,
        }) => {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(saved) = codex::load(request_id) {
                return saved.run(Action::Wait(timeout), format, stdout, _progress);
            }
            return wait::run(request_id, timeout, format, stdout, _progress);
        }
        #[cfg(not(unix))]
        Ok(cli::Invocation::Wait { request_id }) => {
            output::Record::status_error(request_id, None, output::Error::JournalUnsupported, None)
                .into_wait()
        }
        #[cfg(unix)]
        Ok(cli::Invocation::Cancel {
            request_id,
            ack_run_scope,
        }) => actions::cancel::run(request_id, ack_run_scope, _progress)?,
        #[cfg(not(unix))]
        Ok(cli::Invocation::Cancel { request_id }) => {
            output::Record::status_error(request_id, None, output::Error::JournalUnsupported, None)
                .into_cancel()
        }
        #[cfg(unix)]
        Ok(cli::Invocation::Batch(request)) => {
            return actions::batch::run(request, format, stdout, _progress);
        }
        #[cfg(unix)]
        Ok(cli::Invocation::Dispatch(request)) => actions::public_run::run(request, _progress)?,
        #[cfg(unix)]
        Ok(cli::Invocation::AgentTool(task)) => {
            agent::serve(&mut io::stdin().lock(), stdout, &task)?;
            return Ok(0);
        }
        Ok(cli::Invocation::Init(request)) => match actions::init::inspect(request) {
            Ok(report) => output::Record::setup(report),
            Err(error) => output::Record::error(error),
        },
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Ok(cli::Invocation::Fetch { request_id, output }) => {
            if let Some(saved) = codex::load(request_id) {
                return saved.run(Action::Fetch(output.as_deref()), format, stdout, _progress);
            }
            match output {
                Some(path) => actions::fetch::inspect(request_id, &path),
                None => output::Record::error(output::Error::OptionValueRequired),
            }
        }
        Ok(cli::Invocation::Snapshot { operation, repo }) => {
            match snapshot::manage(operation, repo.as_ref()) {
                Ok(report) => output::Record::snapshot(report),
                Err(error) => output::Record::error(error.into()),
            }
        }
        Ok(cli::Invocation::Help) => output::Record::help(),
        Ok(cli::Invocation::Version) => output::Record::version(),
        Err(error) => output::Record::error(error),
    };
    output::write(stdout, format, &record)?;
    Ok(record.code())
}

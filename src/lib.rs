pub mod actions;
mod agents;
mod cli;
mod github;
pub mod journal;
mod output;
mod policy;
mod request;
pub mod result;
mod snapshot;
mod status;
#[cfg(unix)]
mod wait;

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
        Ok(cli::Invocation::Inspect(request)) => match policy::prepare(request) {
            Ok(prepared) => output::Record::prepared(prepared),
            Err(error) => output::Record::error(error),
        },
        Ok(cli::Invocation::Status { request_id, mode }) => status::inspect(request_id, mode),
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
        Ok(cli::Invocation::Dispatch(request)) => actions::public_run::run(request, _progress)?,
        Ok(cli::Invocation::Init(request)) => match actions::init::inspect(request) {
            Ok(report) => output::Record::setup(report),
            Err(error) => output::Record::error(error),
        },
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Ok(cli::Invocation::Fetch { request_id, output }) => {
            actions::fetch::inspect(request_id, &output)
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

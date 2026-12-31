use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::output::{Error, Format};
use crate::request::{
    Argv, CommitSha, Operation, Provider, Publication, ReadMode, Repository, RepositoryError,
    Request, Target,
};
use crate::snapshot::{self, Name, Selector};

pub(crate) const HELP: &str =
    "gh-offload previews GitHub Actions requests and saves local snapshots.

Usage
  gh-offload doctor [--repo OWNER/PROJECT [--sha FULL_COMMIT]]
  gh-offload run --dry-run --repo OWNER/PROJECT --sha FULL_COMMIT [--public]
    [--snapshot NAME|sha256:DIGEST] -- PROGRAM [ARG...]
  gh-offload snapshot create NAME --from FILE [--repo OWNER/PROJECT]
  gh-offload snapshot list [--repo OWNER/PROJECT]
  gh-offload snapshot show NAME|sha256:DIGEST [--repo OWNER/PROJECT]
  gh-offload snapshot remove NAME [--repo OWNER/PROJECT]
  gh-offload agent --provider PROVIDER --repo OWNER/PROJECT [--sha FULL_COMMIT]

Options
  --offline          Skip GitHub and all credential reads
  --json             Write one versioned result
  --jsonl            Write one sequenced final result
  --public           Acknowledge potential publication in a future public Actions run
  --help             Show this help
  --version          Show the version

Snapshot commands and previews that select a snapshot are offline.
Agent providers are codex, claude-code, and antigravity. All agent jobs are blocked.
All other operations require a future release.";

pub(crate) enum Invocation {
    Inspect(Request),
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
    (format, parse_request(args, tail))
}

#[derive(Default)]
struct Options {
    repo: Option<Repository>,
    sha: Option<CommitSha>,
    provider: Option<Provider>,
    snapshot: Option<Selector>,
    offline: bool,
    dry_run: bool,
    public: bool,
    prompt_stdin: bool,
}

fn parse_request(args: Vec<OsString>, tail: Option<Vec<OsString>>) -> Result<Invocation, Error> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") || (args.is_empty() && tail.is_none())
    {
        return Ok(Invocation::Help);
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        return Ok(Invocation::Version);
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
    let mut options = Options::default();
    let mut command = None;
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
            "--dry-run" => set_flag(&mut options.dry_run, inline)?,
            "--public" => set_flag(&mut options.public, inline)?,
            "--prompt-stdin" => set_flag(&mut options.prompt_stdin, inline)?,
            "--snapshot" => {
                let value = inline_or_next(inline, &mut args)?;
                options.snapshot = Some(once(options.snapshot, Selector::parse(&value)?)?);
            }
            "--detach" | "--from-checkpoint" => return Err(Error::Unavailable),
            "doctor" | "run" | "agent" if command.is_none() => command = Some(arg),
            "init" | "snapshot" | "checkpoint" | "status" | "wait" | "logs" | "fetch"
            | "cancel" | "recover" | "batch"
                if command.is_none() =>
            {
                return Err(Error::Unavailable);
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
    let operation = match command.as_deref().and_then(OsStr::to_str) {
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
        },
        Some("agent") if options.snapshot.is_some() => return Err(Error::Unavailable),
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

fn repository(value: &str) -> Result<Repository, Error> {
    Repository::parse(value).map_err(|error| match error {
        RepositoryError::UnsupportedHost => Error::UnsupportedHost,
        RepositoryError::InvalidName => Error::SourceDecisionRequired,
    })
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

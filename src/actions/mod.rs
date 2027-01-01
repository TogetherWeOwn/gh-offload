//! Render an inactive GitHub Actions workflow and model recoverable submission.

pub mod admission;
pub mod artifacts;
#[cfg(unix)]
pub(crate) mod batch;
#[cfg(unix)]
pub(crate) mod cancel;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod codex;
#[cfg(unix)]
pub(crate) mod collect;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod fetch;
pub(crate) mod init;
#[cfg(unix)]
pub(crate) mod logs;
#[cfg(unix)]
pub(crate) mod observe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod protected;
mod public_outputs;
#[cfg(unix)]
pub(crate) mod public_run;
mod workflow;

pub use public_outputs::{InvalidPublicOutputs, PublicOutputs};
pub use workflow::{
    Dispatch, DispatchInputs, PublicRequest, WORKFLOW_PATH, WorkflowError, WorkflowPolicy,
};

#[cfg(unix)]
mod dispatch;
#[cfg(unix)]
mod reconcile;

#[cfg(unix)]
pub use dispatch::{
    ActionsTransport, Response, RunBinding, RunPage, Submission, SubmissionError, recover, submit,
};

#[cfg(unix)]
pub(crate) use dispatch::Record;
#[cfg(unix)]
pub(crate) use reconcile::{PAGE_BYTES, PAGE_SIZE, Resolution, RunQuery};

//! Render an inactive GitHub Actions workflow and model recoverable submission.

#[cfg(unix)]
mod dispatch;
#[cfg(unix)]
mod reconcile;
mod workflow;

#[cfg(unix)]
pub use dispatch::{
    ActionsTransport, Response, RunBinding, RunPage, Submission, SubmissionError, recover, submit,
};
pub use workflow::{
    Dispatch, DispatchInputs, PublicRequest, WORKFLOW_PATH, WorkflowError, WorkflowPolicy,
};

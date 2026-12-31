//! Render an inactive GitHub Actions workflow and encode its public dispatch request.

mod workflow;

pub use workflow::{
    Dispatch, DispatchInputs, PublicRequest, WORKFLOW_PATH, WorkflowError, WorkflowPolicy,
};

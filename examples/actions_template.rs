use std::error::Error;
use std::time::{SystemTime, UNIX_EPOCH};

use gh_offload::actions::{PublicRequest, WorkflowPolicy};

fn main() -> Result<(), Box<dyn Error>> {
    let policy = WorkflowPolicy::new(
        "example/public-check",
        123.try_into()?,
        456.try_into()?,
        "main",
        None,
    )?;
    match std::env::args().nth(1).as_deref() {
        Some("workflow") => print!("{}", policy.render()),
        Some("request") => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
            let dispatch = policy.encode_request(
                PublicRequest {
                    id: "0123456789abcdef0123456789abcdef"
                        .parse()
                        .expect("synthetic ID"),
                    workflow_sha: sha,
                    source_sha: sha,
                    issued_at: now,
                    expires_at: now + 300,
                    argv: &["printf".into(), "%s\n".into(), "public example".into()],
                    public_outputs: None,
                },
                now,
            )?;
            println!("{}", serde_json::to_string_pretty(&dispatch)?);
        }
        _ => return Err("expected workflow or request".into()),
    }
    Ok(())
}

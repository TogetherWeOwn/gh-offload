use futures_util::StreamExt;
use wasm_bindgen::JsValue;
use worker::{Context, Env, Request, Response, ScheduleContext, ScheduledEvent, event};

use crate::{EXPIRE, Hook, INSERT, PAGE, Page, Rejection, read_cursor};

// The fetch macro logs returned errors. Keep SDK errors inside this adapter.
impl From<worker::Error> for Rejection {
    fn from(_: worker::Error) -> Self {
        Self::Unavailable
    }
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _: Context) -> worker::Result<Response> {
    let response = handle(req, env).await.unwrap_or_else(|error| {
        let status = match error {
            Rejection::Unauthorized => 401,
            Rejection::TooLarge => 413,
            Rejection::BadRequest => 400,
            Rejection::Unavailable => 503,
        };
        Response::builder().with_status(status).empty()
    });
    response.headers().set("Cache-Control", "no-store")?;
    Ok(response)
}

async fn handle(mut req: Request, env: Env) -> Result<Response, Rejection> {
    match (req.inner().method().as_str(), req.path().as_str()) {
        ("POST", "/v1/hooks") => {
            let mut hook = Hook::new(
                &env.secret("WEBHOOK_SECRET")?.to_string(),
                req.headers().get("X-Hub-Signature-256")?.as_deref(),
            )?;
            let mut stream = req.stream().map_err(|_| Rejection::BadRequest)?;
            while let Some(chunk) = stream.next().await {
                hook.push(&chunk.map_err(|_| Rejection::BadRequest)?)?;
            }
            let event = req.headers().get("X-GitHub-Event")?.unwrap_or_default();
            let allowed = env.var("ALLOWED_REPOSITORY_IDS")?.to_string();
            if let Some(completion) = hook.finish(&event, &allowed)? {
                // D1 binds JS Numbers. Converting u64 directly would produce BigInt.
                let result = env
                    .d1("DB")?
                    .prepare(INSERT)
                    .bind(&[
                        JsValue::from_f64(completion.repo.0 as f64),
                        JsValue::from_f64(completion.run.0 as f64),
                    ])?
                    .run()
                    .await?;
                if !result.success() {
                    return Err(Rejection::Unavailable);
                }
            }
            Ok(Response::builder().with_status(204).empty())
        }
        ("GET", "/v1/completions") => {
            let after = read_cursor(
                &env.secret("READ_TOKEN")?.to_string(),
                req.headers().get("Authorization")?.as_deref(),
                req.url()?.query(),
            )?;
            let result = env
                .d1("DB")?
                .prepare(PAGE)
                .bind(&[JsValue::from_f64(after as f64)])?
                .all()
                .await?;
            if !result.success() {
                return Err(Rejection::Unavailable);
            }
            Ok(Response::from_json(&Page {
                events: result.results()?,
            })?)
        }
        _ => Ok(Response::builder().with_status(404).empty()),
    }
}

#[event(scheduled)]
async fn scheduled(_: ScheduledEvent, env: Env, _: ScheduleContext) {
    // Reads enforce the cutoff even if cleanup has to wait for the next tick.
    if let Ok(db) = env.d1("DB") {
        let _ = db.prepare(EXPIRE).run().await;
    }
}

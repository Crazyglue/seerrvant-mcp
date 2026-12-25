//! The `manage_media_requests` tool: approve, decline or delete requests on
//! Seerr, as the signed-in user. Each id gets exactly one call, in order, and
//! none is ever retried, because the first attempt may have worked.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use http::StatusCode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    seerr::{SeerrError, UserClient},
    tools::{ToolError, media::RequestStatus},
};

/// The most request ids one call may carry.
const MAX_IDS: usize = 50;

/// How long a batch may wait for Seerr in total before leaving the rest of
/// the ids alone. Each call can wait for Seerr's whole 20-second timeout, so
/// a stalled Seerr could hold a 50-id batch for minutes. Past this limit the
/// ids left are reported in `notAttempted` instead of waited on.
const BATCH_WAIT: Duration = Duration::from_secs(30);

/// What to do with a request. Seerr uses these exact words.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Approve,
    Decline,
    Delete,
}

impl Action {
    /// The word Seerr's routes use for this action.
    fn word(&self) -> &'static str {
        match self {
            Action::Approve => "approve",
            Action::Decline => "decline",
            Action::Delete => "delete",
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    /// What to do with the requests: "approve", "decline" or "delete".
    pub action: Action,
    /// The id of one request, from get_media_requests.
    pub request_id: Option<u64>,
    /// The ids of up to 50 requests. A repeated id is acted on once.
    pub request_ids: Option<Vec<u64>>,
}

/// The part of Seerr's answer to approve and decline that we report. Seerr
/// answers 200 with the whole request; anything unreadable here means we
/// can't confirm what happened.
#[derive(Debug, Deserialize)]
struct Answer {
    #[serde(default)]
    status: Option<RequestStatus>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    request_id: u64,
    succeeded: bool,
    /// Only for approve and decline, where Seerr's answer carries it.
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<RequestStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    total: usize,
    succeeded: usize,
    failed: usize,
    not_attempted: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    action: Action,
    results: Vec<Outcome>,
    /// The ids the batch never reached, in order. Left out when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_attempted: Vec<u64>,
    summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

/// One id's call: what the tool reports, and whether the batch must stop.
/// Only a call that got no answer at all stops it, because the ids left
/// would wait on the same stall; every other answer, clear failure or
/// unclear, lets the batch continue.
enum Step {
    Answered(Outcome),
    Unanswered(Outcome),
}

impl From<Output> for Value {
    fn from(output: Output) -> Self {
        serde_json::to_value(output).expect("the output serializes")
    }
}

/// The ids to act on, duplicates removed and order kept, so nothing is acted
/// on twice. Bad input is rejected before any call to Seerr.
fn ids(input: &Input) -> Result<Vec<u64>, ToolError> {
    let given = match (input.request_id, input.request_ids.as_ref()) {
        (Some(_), Some(_)) => {
            return Err(ToolError::Input(
                "give either requestId or requestIds, not both".into(),
            ));
        }
        (Some(id), None) => vec![id],
        (None, Some(ids)) => ids.clone(),
        (None, None) => {
            return Err(ToolError::Input(
                "give a requestId or a requestIds list".into(),
            ));
        }
    };
    if given.is_empty() {
        return Err(ToolError::Input("the requestIds list is empty".into()));
    }
    if given.len() > MAX_IDS {
        return Err(ToolError::Input(format!(
            "at most {MAX_IDS} requests at a time, but {} were given",
            given.len()
        )));
    }
    if given.contains(&0) {
        return Err(ToolError::Input(
            "request ids must be positive numbers".into(),
        ));
    }
    let mut seen = HashSet::new();
    Ok(given.into_iter().filter(|id| seen.insert(*id)).collect())
}

pub(super) async fn run(client: &UserClient, input: Input) -> Result<Value, ToolError> {
    run_batch(client, input, BATCH_WAIT).await
}

/// The batch loop. The wait limit is a parameter so the time-limit test can
/// use a short one instead of the real 30 seconds.
async fn run_batch(
    client: &UserClient,
    input: Input,
    wait_limit: Duration,
) -> Result<Value, ToolError> {
    let ids = ids(&input)?;
    let started = Instant::now();

    let mut results = Vec::with_capacity(ids.len());
    let mut attempted = 0;
    for (index, id) in ids.iter().enumerate() {
        // After the first call, leave the rest of the ids alone once the
        // batch has spent its wait limit: a stalled Seerr would make every
        // remaining call wait for its timeout too.
        if index > 0 && started.elapsed() >= wait_limit {
            break;
        }
        let step = match input.action {
            Action::Approve | Action::Decline => decide(client, input.action, *id).await,
            Action::Delete => delete(client, *id).await,
        };
        let (outcome, no_answer) = match step {
            Step::Answered(outcome) => (outcome, false),
            Step::Unanswered(outcome) => (outcome, true),
        };
        results.push(outcome);
        attempted = index + 1;
        if no_answer {
            // The next id would wait on the same stall; report what is
            // left instead of acting on it.
            break;
        }
    }

    let not_attempted: Vec<u64> = ids[attempted..].to_vec();
    let not_attempted_count = not_attempted.len();
    let total = ids.len();
    let succeeded = results.iter().filter(|result| result.succeeded).count();
    let note = (!not_attempted.is_empty()).then(|| STOPPED_EARLY.to_owned());
    Ok(Output {
        action: input.action,
        results,
        not_attempted,
        summary: Summary {
            total,
            succeeded,
            failed: total - succeeded - not_attempted_count,
            not_attempted: not_attempted_count,
        },
        note,
    }
    .into())
}

/// POST /request/{id}/approve or /decline. Success is 200, and the request's
/// new status comes from the answer.
async fn decide(client: &UserClient, action: Action, id: u64) -> Step {
    let path = format!("/request/{id}/{}", action.word());
    match client.post::<Value>(&path, &json!({})).await {
        Ok((StatusCode::OK, body)) => match serde_json::from_value::<Answer>(body) {
            Ok(answer) => Step::Answered(Outcome {
                request_id: id,
                succeeded: true,
                status: answer.status,
                error: None,
            }),
            // 200 from something that didn't answer with a request: the
            // action may still have worked.
            Err(_) => Step::Answered(unclear(id)),
        },
        // Any other 2xx is not success for this action.
        Ok((status, _)) => Step::Answered(failed(
            id,
            format!(
                "Seerr answered {status}, which is not success for {}. \
                 Check with get_media_requests before trying again",
                action.word()
            ),
        )),
        // No answer at all: the action may still have worked, and the batch
        // stops so the ids left don't wait on the same stall.
        Err(SeerrError::Unreachable) => Step::Unanswered(unclear(id)),
        // A 5xx or an unreadable answer: unclear, but Seerr answered, so
        // the batch continues.
        Err(SeerrError::BadResponse | SeerrError::Status { status: 500.., .. }) => {
            Step::Answered(unclear(id))
        }
        Err(error) => Step::Answered(failed(id, reason(error))),
    }
}

/// DELETE /request/{id}. Success is 204 with an empty body, so nothing is
/// read from the answer.
async fn delete(client: &UserClient, id: u64) -> Step {
    match client.delete(&format!("/request/{id}")).await {
        Ok(StatusCode::NO_CONTENT) => Step::Answered(Outcome {
            request_id: id,
            succeeded: true,
            status: None,
            error: None,
        }),
        // Any other 2xx is not success for this action.
        Ok(status) => Step::Answered(failed(
            id,
            format!(
                "Seerr answered {status}, which is not success for delete. \
                 Check with get_media_requests before trying again"
            ),
        )),
        // No answer at all: the request may still have been deleted, and
        // the batch stops so the ids left don't wait on the same stall.
        Err(SeerrError::Unreachable) => Step::Unanswered(unclear(id)),
        // A 5xx: unclear, but Seerr answered, so the batch continues.
        Err(SeerrError::Status { status: 500.., .. }) => Step::Answered(unclear(id)),
        Err(error) => Step::Answered(failed(id, reason(error))),
    }
}

fn unclear(id: u64) -> Outcome {
    failed(id, unclear_message().to_owned())
}

fn failed(id: u64, error: String) -> Outcome {
    Outcome {
        request_id: id,
        succeeded: false,
        status: None,
        error: Some(error),
    }
}

/// The message for an answer that leaves the outcome unclear.
fn unclear_message() -> &'static str {
    "Seerr didn't answer clearly, so this may still have gone through. \
     Check with get_media_requests before trying again"
}

/// The note for a batch that left ids alone, shown next to `notAttempted`.
const STOPPED_EARLY: &str = "The batch stopped early because Seerr was too slow \
     or stopped answering. The requests in notAttempted were not changed. Check \
     with get_media_requests before trying again";

/// The message shown for a failure Seerr answered clearly.
fn reason(error: SeerrError) -> String {
    match error {
        // A request is not a title, so don't say "title".
        SeerrError::NotFound => "Seerr couldn't find this request".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::extract::State;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    use super::*;
    use crate::{
        config::Config,
        seerr::{Seerr, Session},
    };

    /// A session for the unit tests. No server checks it, so any value
    /// Seerr would accept works.
    fn session_token() -> String {
        URL_SAFE_NO_PAD.encode("s%3Aunit-test.sig")
    }

    fn client_for(url: &str) -> UserClient {
        let config = Config::new(url, "https://mcp.example.com", 0).expect("valid config");
        let seerr = Seerr::new(&config).expect("the client builds");
        let session = Session::from_token(&session_token()).expect("the session parses");
        seerr.as_user(session)
    }

    async fn slow_delete(State(counter): State<Arc<Mutex<usize>>>) -> StatusCode {
        *counter.lock().unwrap() += 1;
        // Slow enough that a batch with a short limit is sure to stop.
        tokio::time::sleep(Duration::from_millis(300)).await;
        StatusCode::NO_CONTENT
    }

    /// A Seerr that takes 300 ms to answer every delete and counts the
    /// calls, so the wait limit can be tested without waiting 30 seconds.
    async fn slow_seerr() -> (UserClient, Arc<Mutex<usize>>, tokio::task::JoinHandle<()>) {
        let calls = Arc::new(Mutex::new(0));
        let app = axum::Router::new()
            .route("/api/v1/request/{id}", axum::routing::delete(slow_delete))
            .with_state(Arc::clone(&calls));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("the fake server runs");
        });
        (client_for(&format!("http://{addr}")), calls, server)
    }

    #[tokio::test]
    async fn a_batch_stops_once_the_wait_limit_has_passed() {
        let (client, calls, _server) = slow_seerr().await;
        let input: Input = serde_json::from_value(json!({
            "action": "delete",
            "requestIds": [5, 6, 7],
        }))
        .unwrap();

        // The first call takes 300 ms, more than the 100 ms limit, so no
        // further call is made.
        let output = run_batch(&client, input, Duration::from_millis(100))
            .await
            .expect("the batch returns a structure");

        assert_eq!(*calls.lock().unwrap(), 1, "no further call is made");
        assert_eq!(output["notAttempted"], json!([6, 7]));
        // The first call answered with a success before the limit passed.
        assert_eq!(
            output["summary"],
            json!({ "total": 3, "succeeded": 1, "failed": 0, "notAttempted": 2 })
        );
        assert!(
            output["note"].is_string(),
            "the batch says it stopped early"
        );
    }
}

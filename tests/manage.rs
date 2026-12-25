//! HTTP-level tests for the `manage_media_requests` tool. Every assertion
//! goes through `/mcp` against the fake Seerr, so each test pins down both
//! the tool's output and what the app actually sent to Seerr.

mod common;

use common::*;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

/// The per-id results of a structured output.
fn results_of(output: &Value) -> Vec<Value> {
    output["results"].as_array().expect("results").clone()
}

/// The error of one failed result.
fn error_of(result: &Value) -> String {
    result["error"]
        .as_str()
        .expect("a failed result carries an error")
        .to_owned()
}

/// Call the tool as `token`.
async fn manage(env: &Env, token: &str, arguments: Value) -> (Value, Vec<ToolCall>) {
    let captured = mcp_call_tool(&env.router, token, "manage_media_requests", arguments).await;
    let result = result_of(&captured);
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "the call returned a structure, not a bare error: {result}"
    );
    let output = structured(&result);
    (output, env.seerr.tool_calls())
}

// ---------------------------------------------------------------------------
// 1. Each action sends the exact method and path with the caller's cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_action_sends_the_exact_method_and_path_with_the_callers_cookie() {
    let (env, token) = signed_in("manage-paths").await;

    env.seerr.force_manage(200, r#"{"id": 5, "status": 2}"#);
    let (output, _) = manage(&env, &token, json!({ "action": "approve", "requestId": 5 })).await;
    assert_eq!(output["action"], json!("approve"));
    assert_eq!(results_of(&output)[0]["status"], json!("approved"));

    env.seerr.force_manage(200, r#"{"id": 6, "status": 3}"#);
    let (output, _) = manage(&env, &token, json!({ "action": "decline", "requestId": 6 })).await;
    assert_eq!(output["action"], json!("decline"));
    assert_eq!(results_of(&output)[0]["status"], json!("declined"));

    env.seerr.force_manage(204, "");
    let (output, _) = manage(&env, &token, json!({ "action": "delete", "requestId": 7 })).await;
    assert_eq!(output["action"], json!("delete"));

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 3, "exactly one call per action");
    let expected = [
        ("POST", "/api/v1/request/5/approve"),
        ("POST", "/api/v1/request/6/decline"),
        ("DELETE", "/api/v1/request/7"),
    ];
    for (call, (method, path)) in calls.iter().zip(expected) {
        assert_eq!((call.method.as_str(), call.path.as_str()), (method, path));
        assert_eq!(call.query, "", "no query string");
        assert_eq!(
            call.cookie.as_deref(),
            Some(session_cookie(&token).as_str()),
            "the call carries the caller's own session cookie"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Delete succeeds with 204 and an empty body
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_succeeds_with_204_and_an_empty_body() {
    let (env, token) = signed_in("manage-delete-204").await;
    env.seerr.force_manage(204, "");

    let (output, calls) = manage(&env, &token, json!({ "action": "delete", "requestId": 5 })).await;

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, "DELETE");
    assert_eq!(calls[0].path, "/api/v1/request/5");
    let results = results_of(&output);
    assert_eq!(results[0]["requestId"], json!(5));
    assert_eq!(results[0]["succeeded"], json!(true));
    assert_eq!(results[0].get("status"), None, "delete has no status");
    assert_eq!(results[0].get("error"), None);
    assert_eq!(
        output["summary"],
        json!({ "total": 1, "succeeded": 1, "failed": 0, "notAttempted": 0 })
    );
    assert_eq!(output.get("notAttempted"), None, "nothing was left");
    assert_eq!(output.get("note"), None);
}

// ---------------------------------------------------------------------------
// 3. A batch that partly fails keeps every result and the summary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_batch_that_partly_fails_still_returns_every_result() {
    let (env, token) = signed_in("manage-partial").await;
    env.seerr.queue_manage(vec![
        (200, r#"{"id": 5, "status": 2}"#),
        (
            409,
            r#"{"message": "Only pending requests can be approved or declined."}"#,
        ),
        (200, r#"{"id": 7, "status": 2}"#),
    ]);

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "approve", "requestIds": [5, 6, 7] }),
    )
    .await;

    assert_eq!(calls.len(), 3, "one call per id, in order");
    let results = results_of(&output);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["requestId"], json!(5));
    assert_eq!(results[0]["succeeded"], json!(true));
    assert_eq!(results[0]["status"], json!("approved"));
    assert_eq!(results[1]["requestId"], json!(6));
    assert_eq!(results[1]["succeeded"], json!(false));
    assert!(
        error_of(&results[1]).contains("Only pending requests"),
        "Seerr's refusal is passed on: {:?}",
        results[1]
    );
    assert_eq!(results[2]["requestId"], json!(7));
    assert_eq!(results[2]["succeeded"], json!(true));
    assert_eq!(
        output["summary"],
        json!({ "total": 3, "succeeded": 2, "failed": 1, "notAttempted": 0 })
    );
    assert_eq!(output.get("notAttempted"), None, "nothing was left");
    assert_eq!(output.get("note"), None);

    // Every id failed: still this structure, not a bare error.
    env.seerr.clear_tool_calls();
    env.seerr
        .force_manage(404, r#"{"message": "Request not found."}"#);
    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "delete", "requestIds": [8, 9] }),
    )
    .await;
    assert_eq!(calls.len(), 2);
    let results = results_of(&output);
    assert_eq!(results.len(), 2);
    for result in &results {
        assert_eq!(result["succeeded"], json!(false));
        assert!(error_of(result).contains("couldn't find this request"));
    }
    assert_eq!(
        output["summary"],
        json!({ "total": 2, "succeeded": 0, "failed": 2, "notAttempted": 0 })
    );
    assert_eq!(output.get("notAttempted"), None, "nothing was left");
    assert_eq!(output.get("note"), None);
}

// ---------------------------------------------------------------------------
// 4. Duplicate ids are acted on once, keeping order
// ---------------------------------------------------------------------------

#[tokio::test]
async fn duplicate_ids_are_acted_on_once() {
    let (env, token) = signed_in("manage-dupes").await;
    env.seerr.force_manage(200, r#"{"status": 2}"#);

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "approve", "requestIds": [6, 5, 6, 5, 6] }),
    )
    .await;

    let results = results_of(&output);
    assert_eq!(results.len(), 2, "the duplicates are removed, order kept");
    assert_eq!(results[0]["requestId"], json!(6));
    assert_eq!(results[1]["requestId"], json!(5));
    assert_eq!(
        output["summary"],
        json!({ "total": 2, "succeeded": 2, "failed": 0, "notAttempted": 0 })
    );

    assert_eq!(calls.len(), 2, "nothing is acted on twice");
    assert_eq!(calls[0].path, "/api/v1/request/6/approve");
    assert_eq!(calls[1].path, "/api/v1/request/5/approve");
}

// ---------------------------------------------------------------------------
// 5. Bad input makes zero calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bad_input_makes_zero_calls() {
    let (env, token) = signed_in("manage-bad-input").await;

    struct Case {
        label: &'static str,
        arguments: Value,
        expects: &'static str,
    }
    let cases = [
        Case {
            label: "both requestId and requestIds",
            arguments: json!({ "action": "approve", "requestId": 5, "requestIds": [6] }),
            expects: "not both",
        },
        Case {
            label: "neither",
            arguments: json!({ "action": "approve" }),
            expects: "give a requestId",
        },
        Case {
            label: "empty requestIds",
            arguments: json!({ "action": "approve", "requestIds": [] }),
            expects: "empty",
        },
        Case {
            label: "zero requestId",
            arguments: json!({ "action": "approve", "requestId": 0 }),
            expects: "positive",
        },
        Case {
            label: "zero inside requestIds",
            arguments: json!({ "action": "delete", "requestIds": [5, 0] }),
            expects: "positive",
        },
        Case {
            label: "more than 50 ids",
            arguments: json!({ "action": "approve", "requestIds": (1..=51).collect::<Vec<_>>() }),
            expects: "at most 50",
        },
        Case {
            label: "unknown action",
            arguments: json!({ "action": "remove", "requestId": 5 }),
            expects: "failed to deserialize parameters",
        },
        Case {
            label: "missing action",
            arguments: json!({ "requestId": 5 }),
            expects: "failed to deserialize parameters",
        },
        Case {
            label: "userId present",
            arguments: json!({ "action": "approve", "requestId": 5, "userId": 1 }),
            expects: "unknown field `userId`",
        },
    ];
    for case in cases {
        let captured = mcp_call_tool(
            &env.router,
            &token,
            "manage_media_requests",
            case.arguments.clone(),
        )
        .await;
        let result = result_of(&captured);
        assert_eq!(result["isError"], json!(true), "{}", case.label);
        let error = content_text(&result);
        assert!(
            error.contains(case.expects),
            "{}: error was {error:?}",
            case.label
        );
        assert!(
            env.seerr.tool_calls().is_empty(),
            "{}: called Seerr with {:?}",
            case.label,
            env.seerr.tool_calls()
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Exactly 50 ids is allowed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fifty_ids_is_the_allowed_maximum() {
    let (env, token) = signed_in("manage-fifty").await;
    env.seerr.force_manage(200, r#"{"status": 2}"#);

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "approve", "requestIds": (1..=50).collect::<Vec<_>>() }),
    )
    .await;

    assert_eq!(calls.len(), 50, "one call per id");
    assert_eq!(
        output["summary"],
        json!({ "total": 50, "succeeded": 50, "failed": 0, "notAttempted": 0 })
    );
    assert_eq!(output.get("notAttempted"), None, "nothing was left");
    assert_eq!(output.get("note"), None);
}

// ---------------------------------------------------------------------------
// 7. Seerr's refusals are passed on, one call each
// ---------------------------------------------------------------------------

#[tokio::test]
async fn seerr_refusals_are_passed_on() {
    struct Case {
        label: &'static str,
        action: &'static str,
        status: u16,
        body: &'static str,
        expects: &'static str,
    }
    let cases = [
        Case {
            // 401 on delete means "not allowed", not "signed out".
            label: "401 on delete is not allowed",
            action: "delete",
            status: 401,
            body: r#"{"message": "You do not have permission to delete this request."}"#,
            expects: "You do not have permission to delete this request.",
        },
        Case {
            label: "403",
            action: "approve",
            status: 403,
            body: r#"{"message": "You do not have permission to access this endpoint"}"#,
            expects: "You do not have permission to access this endpoint",
        },
        Case {
            label: "404",
            action: "delete",
            status: 404,
            body: r#"{"message": "Request not found."}"#,
            expects: "couldn't find this request",
        },
        Case {
            label: "409 means the request is no longer pending",
            action: "approve",
            status: 409,
            body: r#"{"message": "Only pending requests can be approved or declined."}"#,
            expects: "Only pending requests can be approved or declined.",
        },
    ];
    for case in cases {
        let (env, token) = signed_in(&format!("manage-refusal-{}", case.status)).await;
        env.seerr.force_manage(case.status, case.body);

        let (output, calls) = manage(
            &env,
            &token,
            json!({ "action": case.action, "requestId": 5 }),
        )
        .await;

        assert_eq!(calls.len(), 1, "{}: exactly one call", case.label);
        let results = results_of(&output);
        assert_eq!(results.len(), 1, "{}", case.label);
        assert_eq!(results[0]["succeeded"], json!(false), "{}", case.label);
        let error = error_of(&results[0]);
        assert!(
            error.contains(case.expects),
            "{}: error was {error:?}",
            case.label
        );
    }
}

// ---------------------------------------------------------------------------
// 8. Unclear answers: one call, and the user is told to check
// ---------------------------------------------------------------------------

#[tokio::test]
async fn unclear_answers_make_one_call_and_say_to_check() {
    struct Case {
        label: &'static str,
        action: &'static str,
        setup: fn(&FakeSeerr),
    }
    let cases = [
        Case {
            label: "500",
            action: "approve",
            setup: |seerr| seerr.force_manage(500, r#"{"message": "boom"}"#),
        },
        Case {
            label: "dropped connection",
            action: "delete",
            setup: |seerr| seerr.drop_manage_connection(),
        },
        Case {
            label: "200 with an unreadable body",
            action: "decline",
            setup: |seerr| seerr.force_manage(200, "<html>ok</html>"),
        },
    ];
    for case in cases {
        let (env, token) = signed_in(&format!("manage-unclear-{}", case.label)).await;
        (case.setup)(&env.seerr);

        let (output, calls) = manage(
            &env,
            &token,
            json!({ "action": case.action, "requestId": 5 }),
        )
        .await;

        assert_eq!(calls.len(), 1, "{}: the call is never retried", case.label);
        let results = results_of(&output);
        assert_eq!(results[0]["succeeded"], json!(false), "{}", case.label);
        let error = error_of(&results[0]);
        assert!(
            error.contains("may still have gone through"),
            "{}: error was {error:?}",
            case.label
        );
        assert!(
            error.contains("get_media_requests"),
            "{}: error was {error:?}",
            case.label
        );
        assert_eq!(
            output["summary"],
            json!({ "total": 1, "succeeded": 0, "failed": 1, "notAttempted": 0 }),
            "{}",
            case.label
        );
        assert_eq!(output.get("note"), None, "{}", case.label);
    }
}

// ---------------------------------------------------------------------------
// 9. An unexpected 2xx is not success
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unexpected_2xx_is_not_success() {
    // 202 on approve: approve's success is 200 only.
    let (env, token) = signed_in("manage-202").await;
    env.seerr.force_manage(202, r#"{"message": "accepted"}"#);
    let (output, calls) =
        manage(&env, &token, json!({ "action": "approve", "requestId": 5 })).await;
    assert_eq!(calls.len(), 1, "never retried");
    let results = results_of(&output);
    assert_eq!(results[0]["succeeded"], json!(false));
    let error = error_of(&results[0]);
    assert!(error.contains("202"), "error was {error:?}");
    assert!(error.contains("get_media_requests"), "error was {error:?}");

    // 200 on delete: delete's success is 204 only.
    let (env, token) = signed_in("manage-delete-200").await;
    env.seerr.force_manage(200, r#"{"id": 5}"#);
    let (output, calls) = manage(&env, &token, json!({ "action": "delete", "requestId": 5 })).await;
    assert_eq!(calls.len(), 1);
    let results = results_of(&output);
    assert_eq!(results[0]["succeeded"], json!(false));
    let error = error_of(&results[0]);
    assert!(error.contains("200"), "error was {error:?}");
}

// ---------------------------------------------------------------------------
// 10. Two users: each call carries only their own cookie
// ---------------------------------------------------------------------------

#[tokio::test]
async fn each_users_calls_carry_only_their_own_cookie() {
    let (env, alice) = signed_in("alice-token").await;
    let bob = sign_in(&env, &env.router, "bob-token").await;
    env.seerr.force_manage(200, r#"{"status": 2}"#);

    manage(
        &env,
        &alice,
        json!({ "action": "approve", "requestIds": [5, 6] }),
    )
    .await;
    env.seerr.force_manage(204, "");
    manage(&env, &bob, json!({ "action": "delete", "requestId": 7 })).await;

    let calls = env.seerr.tool_calls();
    assert_eq!(calls.len(), 3, "two for Alice, one for Bob");
    let alice_cookie = session_cookie(&alice);
    let bob_cookie = session_cookie(&bob);
    assert_ne!(alice_cookie, bob_cookie, "the two sessions differ");
    assert_eq!(calls[0].cookie.as_deref(), Some(alice_cookie.as_str()));
    assert_eq!(calls[1].cookie.as_deref(), Some(alice_cookie.as_str()));
    assert_eq!(calls[2].cookie.as_deref(), Some(bob_cookie.as_str()));
}

// ---------------------------------------------------------------------------
// 11. A dropped connection on any action: one call, unclear message
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dropped_connection_on_any_action_says_it_may_still_have_gone_through() {
    for (action, method) in [
        ("approve", "POST"),
        ("decline", "POST"),
        ("delete", "DELETE"),
    ] {
        let (env, token) = signed_in(&format!("manage-drop-{action}")).await;
        env.seerr.drop_manage_connection();

        let (output, calls) =
            manage(&env, &token, json!({ "action": action, "requestId": 5 })).await;

        assert_eq!(calls.len(), 1, "{action}: the call is never retried");
        assert_eq!(calls[0].method, method, "{action}");
        let results = results_of(&output);
        assert_eq!(results[0]["succeeded"], json!(false), "{action}");
        let error = error_of(&results[0]);
        assert!(
            error.contains("may still have gone through"),
            "{action}: error was {error:?}"
        );
        assert!(error.contains("get_media_requests"), "{action}: {error}");
    }
}

// ---------------------------------------------------------------------------
// 12. A dropped connection stops the batch; what is left is listed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dropped_connection_stops_the_batch_and_lists_what_is_left() {
    let (env, token) = signed_in("manage-drop-batch").await;
    env.seerr.drop_manage_connection();

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "delete", "requestIds": [5, 6, 7] }),
    )
    .await;

    assert_eq!(
        calls.len(),
        1,
        "the batch stops at the call that got no answer"
    );
    assert_eq!(calls[0].path, "/api/v1/request/5");
    let results = results_of(&output);
    assert_eq!(results.len(), 1);
    assert!(error_of(&results[0]).contains("may still have gone through"));
    assert_eq!(
        output["notAttempted"],
        json!([6, 7]),
        "the ids left, in order"
    );
    assert_eq!(
        output["summary"],
        json!({ "total": 3, "succeeded": 0, "failed": 1, "notAttempted": 2 })
    );
    let note = output["note"]
        .as_str()
        .expect("the batch says why it stopped");
    assert!(note.contains("stopped early"), "{note}");
    assert!(note.contains("not changed"), "{note}");
}

// ---------------------------------------------------------------------------
// 13. A drop after one success still reports the success
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_drop_after_a_success_still_reports_the_success() {
    let (env, token) = signed_in("manage-drop-after-success").await;
    env.seerr.queue_manage(vec![(204, "")]);
    env.seerr.drop_manage_on_call(2);

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "delete", "requestIds": [5, 6, 7] }),
    )
    .await;

    assert_eq!(
        calls.len(),
        2,
        "the first id succeeded, the second got no answer"
    );
    let results = results_of(&output);
    assert_eq!(results[0]["succeeded"], json!(true), "the success is kept");
    assert_eq!(results[1]["succeeded"], json!(false));
    assert!(error_of(&results[1]).contains("may still have gone through"));
    assert_eq!(output["notAttempted"], json!([7]));
    assert_eq!(
        output["summary"],
        json!({ "total": 3, "succeeded": 1, "failed": 1, "notAttempted": 1 })
    );
    assert!(output["note"].is_string());
}

// ---------------------------------------------------------------------------
// 14. A 5xx in the middle does not stop the batch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_500_in_the_middle_does_not_stop_the_batch() {
    let (env, token) = signed_in("manage-500-middle").await;
    env.seerr.queue_manage(vec![
        (200, r#"{"id": 5, "status": 2}"#),
        (500, r#"{"message": "boom"}"#),
        (200, r#"{"id": 7, "status": 2}"#),
    ]);

    let (output, calls) = manage(
        &env,
        &token,
        json!({ "action": "approve", "requestIds": [5, 6, 7] }),
    )
    .await;

    assert_eq!(calls.len(), 3, "the batch continues past a 5xx");
    let results = results_of(&output);
    assert_eq!(results[0]["succeeded"], json!(true));
    assert_eq!(results[1]["succeeded"], json!(false));
    assert!(error_of(&results[1]).contains("may still have gone through"));
    assert_eq!(results[2]["succeeded"], json!(true));
    assert_eq!(
        output["summary"],
        json!({ "total": 3, "succeeded": 2, "failed": 1, "notAttempted": 0 })
    );
    assert_eq!(output.get("notAttempted"), None, "nothing was left");
    assert_eq!(output.get("note"), None);
}

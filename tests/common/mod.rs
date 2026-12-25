//! Shared integration-test harness: fake Plex and Seerr servers plus an
//! in-process driver for the seerrvant-mcp router.
//!
//! The fakes are real axum servers on `127.0.0.1:0` so the app's `reqwest`
//! clients talk to them over real HTTP. The app itself is driven with
//! `tower::ServiceExt::oneshot` on a cloned router; clones share state.

#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderName, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;

use seerrvant_mcp::config::Config;

pub const PUBLIC_URL: &str = "https://mcp.example.com";
pub const HOST: &str = "mcp.example.com";
pub const CLIENT_ID: &str = "seerrvant-mcp";
pub const CLAUDE_REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";
pub const DEFAULT_STATE: &str = "test-state-123";
pub const SEERR_FORBIDDEN_BODY: &str =
    r#"{"status":403,"error":"You do not have permission to access this endpoint"}"#;
/// Seerr's own answer to a wrong email address or password on `/auth/local`.
pub const SEERR_LOCAL_FORBIDDEN_BODY: &str = r#"{"message":"Access denied."}"#;

/// A 43-character base64url verifier and the S256 challenge for it.
pub fn pkce() -> (String, String) {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("random source works");
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// The response from driving the router, with the body read into a string.
pub struct Captured {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Captured {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("response body is JSON")
    }

    pub fn header(&self, name: HeaderName) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn set_cookies(&self) -> Vec<&str> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect()
    }

    pub fn location(&self) -> String {
        self.header(header::LOCATION)
            .expect("response has a Location header")
            .to_owned()
    }

    /// The query parameters of the Location (or Uri) this response redirects to.
    pub fn redirect_params(&self) -> Vec<(String, String)> {
        query_params(&self.location())
    }
}

pub fn query_params(url: &str) -> Vec<(String, String)> {
    let parsed = Url::parse(url).expect("valid url");
    parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// Drive the router with one request and capture the response.
pub async fn send(router: &Router, request: Request<Body>) -> Captured {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router error is infallible");
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 4 * 1024 * 1024).await.unwrap();
    Captured {
        status: parts.status,
        headers: parts.headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

pub fn request(method: Method, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .expect("valid request")
}

pub fn form_body(params: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter().copied())
        .finish()
}

/// A GET request carrying a browser cookie.
pub fn get_cookie(uri: &str, cookie: &str) -> Request<Body> {
    let mut req = request(Method::GET, uri);
    req.headers_mut()
        .insert(header::COOKIE, cookie.parse().expect("cookie is ASCII"));
    req
}

/// GET `/oauth/authorize` with arbitrary query parameters.
pub async fn authorize_with(router: &Router, params: &[(&str, &str)]) -> Captured {
    let uri = format!("/oauth/authorize?{}", form_body(params));
    send(router, request(Method::GET, &uri)).await
}

/// POST `/oauth/register` with the given redirect addresses.
pub async fn register(router: &Router, redirect_uris: &[&str]) -> Captured {
    let mut req = request(Method::POST, "/oauth/register");
    *req.body_mut() = Body::from(json!({ "redirect_uris": redirect_uris }).to_string());
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    send(router, req).await
}

// ---------------------------------------------------------------------------
// Fake Plex
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PinRecord {
    code: String,
    token: Option<String>,
}

#[derive(Clone)]
pub struct PlexRequest {
    pub method: String,
    pub uri: String,
    pub headers: HeaderMap,
}

impl PlexRequest {
    pub fn header(&self, name: HeaderName) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

#[derive(Default)]
struct PlexState {
    next_id: u64,
    pins: HashMap<u64, PinRecord>,
    order: Vec<u64>,
    default_token: Option<String>,
    requests: Vec<PlexRequest>,
}

/// Fake Plex PIN service. Tests choose the token a pin returns, or leave it
/// unapproved.
pub struct FakePlex {
    pub url: String,
    state: Arc<Mutex<PlexState>>,
    _server: tokio::task::JoinHandle<()>,
}

impl FakePlex {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(PlexState::default()));
        let app = Router::new()
            .route("/api/v2/pins", post(create_pin))
            .route("/api/v2/pins/{id}", get(get_pin))
            .with_state(state.clone());
        let (url, _server) = spawn(app).await;
        Self {
            url,
            state,
            _server,
        }
    }

    /// The token returned for pins created from now on. `None` leaves them
    /// unapproved.
    pub fn set_default_token(&self, token: Option<&str>) {
        self.state.lock().unwrap().default_token = token.map(str::to_owned);
    }

    /// Approve the most recently created pin with `token`.
    pub fn approve_latest(&self, token: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(id) = state.order.last().copied()
            && let Some(pin) = state.pins.get_mut(&id)
        {
            pin.token = Some(token.to_owned());
        }
    }

    pub fn approve(&self, id: u64, token: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(pin) = state.pins.get_mut(&id) {
            pin.token = Some(token.to_owned());
        }
    }

    pub fn last_pin_id(&self) -> Option<u64> {
        self.state.lock().unwrap().order.last().copied()
    }

    pub fn pin_count(&self) -> usize {
        self.state.lock().unwrap().pins.len()
    }

    pub fn requests(&self) -> Vec<PlexRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn request_count(&self) -> usize {
        self.state.lock().unwrap().requests.len()
    }

    pub fn clear_requests(&self) {
        self.state.lock().unwrap().requests.clear();
    }
}

async fn create_pin(
    State(state): State<Arc<Mutex<PlexState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    let (id, code) = {
        let mut state = state.lock().unwrap();
        state.requests.push(record("POST", &uri, &headers));
        state.next_id += 1;
        let id = state.next_id;
        let code = format!("CODE-{id}");
        let token = state.default_token.clone();
        state.pins.insert(
            id,
            PinRecord {
                code: code.clone(),
                token,
            },
        );
        state.order.push(id);
        (id, code)
    };
    (StatusCode::CREATED, Json(json!({ "id": id, "code": code }))).into_response()
}

async fn get_pin(
    State(state): State<Arc<Mutex<PlexState>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    let id: u64 = id.parse().unwrap_or(u64::MAX);
    let token = {
        let mut state = state.lock().unwrap();
        state.requests.push(record("GET", &uri, &headers));
        state.pins.get(&id).and_then(|pin| pin.token.clone())
    };
    match token {
        Some(token) => (StatusCode::OK, Json(json!({ "authToken": token }))).into_response(),
        None => (StatusCode::OK, Json(json!({ "authToken": Value::Null }))).into_response(),
    }
}

fn record(method: &str, uri: &axum::http::Uri, headers: &HeaderMap) -> PlexRequest {
    PlexRequest {
        method: method.to_owned(),
        uri: uri.to_string(),
        headers: headers.clone(),
    }
}

// ---------------------------------------------------------------------------
// Fake Seerr
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SeerrUser {
    pub id: u64,
    pub display_name: String,
    pub email: String,
}

impl SeerrUser {
    pub fn new(id: u64, display_name: &str, email: &str) -> Self {
        Self {
            id,
            display_name: display_name.to_owned(),
            email: email.to_owned(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "displayName": self.display_name,
            "email": self.email,
        })
    }
}

/// A local account: the password it signs in with, and the user it issues.
#[derive(Clone)]
struct LocalAccount {
    password: String,
    user: SeerrUser,
}

/// What `GET /api/v1/settings/public` answers when a test hasn't set it:
/// Plex offered, password off, as before local sign-in existed.
fn default_public_settings() -> Value {
    json!({
        "localLogin": false,
        "mediaServerLogin": true,
        "mediaServerType": 1,
    })
}

struct SessionData {
    user: SeerrUser,
    ended: bool,
}

#[derive(Clone)]
pub struct Forced {
    pub status: u16,
    pub body: String,
}

#[derive(Clone)]
pub struct SeerrRequest {
    /// The raw `Cookie` header the app sent, if any.
    pub cookie: Option<String>,
    /// The raw request body, if any.
    pub body: Option<String>,
}

impl SeerrRequest {
    /// The value of the `connect.sid` cookie, if present.
    pub fn connect_sid(&self) -> Option<&str> {
        let cookie = self.cookie.as_deref()?;
        cookie.split(';').find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name.trim() == "connect.sid").then(|| value.trim())
        })
    }
}

/// One call a tool made to one of the fake Seerr's endpoints.
#[derive(Clone, Debug)]
pub struct ToolCall {
    pub method: String,
    /// The raw path, e.g. `/api/v1/movie/550`.
    pub path: String,
    /// The raw query string without the `?`, empty when there is none.
    pub query: String,
    /// The raw `Cookie` header the app sent, if any.
    pub cookie: Option<String>,
    /// The raw request body, if any.
    pub body: Option<String>,
}

/// What one fake Seerr endpoint answers: a per-query or per-id answer
/// first, then queued responses, then the forced one, then the configured
/// JSON, then a 404. A configured redirect beats all but the keyed ones.
#[derive(Default)]
struct EndpointState {
    /// An answer for one id, ahead of the endpoint's general answers. Only
    /// the movie and TV details endpoints carry ids. The flag says whether
    /// a missing `id` in the answer is filled in from the path, so a test
    /// doesn't have to repeat the id; `force_*_for` leaves it off, to send
    /// a wrong or missing id on purpose.
    by_id: HashMap<u64, (Forced, bool)>,
    queue: VecDeque<Forced>,
    forced: Option<Forced>,
    json: Option<Value>,
    /// The status a configured JSON answer carries: 200 for reads, 201 for
    /// Seerr's request endpoint.
    ok_status: StatusCode,
    /// A `Location` to answer with instead, so the app must refuse to follow.
    redirect: Option<String>,
    /// Answers keyed by the decoded `query` parameter, for `/search`.
    by_query: HashMap<String, Value>,
}

impl EndpointState {
    /// Forget every configured answer, the redirect and the keyed ones
    /// included, so a setter really does establish what the endpoint
    /// answers.
    fn clear_answers(&mut self) {
        self.queue.clear();
        self.forced = None;
        self.redirect = None;
        self.by_query.clear();
        self.by_id.clear();
    }

    /// The answer for one `query` parameter value, when keyed, otherwise
    /// the endpoint's configured answer.
    fn response_for_query(&mut self, query: Option<&str>) -> Response {
        if let Some(json) = query.and_then(|query| self.by_query.get(query).cloned()) {
            return (self.ok_status, Json(json)).into_response();
        }
        self.response()
    }

    fn response(&mut self) -> Response {
        self.response_for(None)
    }

    fn response_for(&mut self, id: Option<u64>) -> Response {
        if let Some(id) = id
            && let Some((forced, fill_id)) = self.by_id.get(&id).cloned()
        {
            return id_response(&forced, fill_id, id);
        }
        if let Some(location) = &self.redirect {
            return (
                StatusCode::FOUND,
                [(header::LOCATION, location.as_str())],
                "",
            )
                .into_response();
        }
        if let Some(forced) = self.queue.pop_front() {
            return forced_response(&forced);
        }
        if let Some(forced) = &self.forced {
            return forced_response(forced);
        }
        if let Some(json) = &self.json {
            return (self.ok_status, Json(json.clone())).into_response();
        }
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "fake Seerr has no response configured for this endpoint" })),
        )
            .into_response()
    }
}

/// The answer for one id: when the test configured it without an `id` and
/// asked for the fill, the path's id stands in, so the answer is the title
/// that was asked for. An answer that carries an id, and every forced
/// answer, passes through, so a test can send a wrong or missing one.
fn id_response(forced: &Forced, fill_id: bool, id: u64) -> Response {
    let status = StatusCode::from_u16(forced.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if fill_id
        && let Ok(mut value) = serde_json::from_str::<Value>(&forced.body)
        && value.get("id").is_none()
    {
        value["id"] = json!(id);
        return (status, Json(value)).into_response();
    }
    (status, forced.body.clone()).into_response()
}

#[derive(Default)]
struct SeerrState {
    token_to_session: HashMap<String, String>,
    sessions: HashMap<String, SessionData>,
    next_session: u64,
    force_login: Option<Forced>,
    force_me: Option<Forced>,
    login_requests: Vec<SeerrRequest>,
    me_requests: Vec<SeerrRequest>,
    /// The JSON `GET /api/v1/settings/public` answers with, or the default
    /// (Plex offered, password off) when unset.
    settings_json: Option<Value>,
    /// Force the status and body of `GET /api/v1/settings/public`.
    force_settings: Option<Forced>,
    /// How many times the public settings have been read.
    settings_requests: usize,
    /// Delay every public settings answer by this long, if set.
    settings_delay: Option<u64>,
    /// Local accounts by lowercased email address.
    local_accounts: HashMap<String, LocalAccount>,
    /// Force the status and body of `POST /api/v1/auth/local`.
    force_local_login: Option<Forced>,
    /// Recorded `POST /api/v1/auth/local` calls, in order.
    local_login_requests: Vec<SeerrRequest>,
    /// Delay every local sign-in answer by this long, if set.
    local_login_delay: Option<u64>,
    search: EndpointState,
    movie: EndpointState,
    tv: EndpointState,
    request: EndpointState,
    request_list: EndpointState,
    request_one: EndpointState,
    /// Shared by the approve, decline and delete endpoints, so a batch can
    /// queue one answer per call.
    manage: EndpointState,
    service_radarr: EndpointState,
    service_sonarr: EndpointState,
    service_details: EndpointState,
    tool_calls: Vec<ToolCall>,
    /// Drop the connection on the next `POST /api/v1/request`, after
    /// recording it, without answering.
    drop_request: bool,
    /// How many calls the request endpoint has answered or dropped.
    request_calls: usize,
    /// Drop the connection on the nth call to `POST /api/v1/request`
    /// (1-based), after recording it, without answering.
    drop_request_at: Option<usize>,
    /// Delay every movie and TV details answer by this long, if set.
    details_delay: Option<u64>,
    /// Movie and TV details calls in progress, and the most there ever were.
    details_in_flight: usize,
    details_peak: usize,
    /// Delay every search answer by this long, if set.
    search_delay: Option<u64>,
    /// Searches in progress, and the most there ever were.
    search_in_flight: usize,
    search_peak: usize,
    /// How many calls the manage endpoints have answered or dropped.
    manage_calls: usize,
    /// Drop the connection on the nth call to one of the manage endpoints
    /// (1-based), after recording it, without answering.
    drop_manage_at: Option<usize>,
}

/// Fake Seerr. Issues one session per Plex token, answers `/auth/me` for known
/// sessions, and lets tests force responses or end a session.
pub struct FakeSeerr {
    pub url: String,
    state: Arc<Mutex<SeerrState>>,
    _server: tokio::task::JoinHandle<()>,
}

impl FakeSeerr {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(SeerrState::default()));
        {
            let mut state = state.lock().unwrap();
            state.request.ok_status = StatusCode::CREATED;
            // The default keeps the consent page Plex-only, as it was before
            // local sign-in existed.
            state.settings_json = Some(default_public_settings());
        }
        let app = Router::new()
            .route("/api/v1/auth/plex", post(seerr_login))
            .route("/api/v1/auth/local", post(seerr_local_login))
            .route("/api/v1/auth/me", get(seerr_me))
            .route("/api/v1/settings/public", get(seerr_settings_public))
            .route("/api/v1/search", get(seerr_search))
            .route("/api/v1/movie/{id}", get(seerr_movie))
            .route("/api/v1/tv/{id}", get(seerr_tv))
            .route(
                "/api/v1/request",
                get(seerr_request_list).post(seerr_request),
            )
            .route("/api/v1/request/{id}", get(seerr_request_one))
            .route("/api/v1/request/{id}/approve", post(seerr_manage))
            .route("/api/v1/request/{id}/decline", post(seerr_manage))
            .route("/api/v1/request/{id}", delete(seerr_delete))
            .route("/api/v1/service/radarr", get(seerr_service_radarr))
            .route("/api/v1/service/sonarr", get(seerr_service_sonarr))
            .route(
                "/api/v1/service/{service_type}/{server_id}",
                get(seerr_service_details),
            )
            .with_state(state.clone());
        let (url, _server) = spawn(app).await;
        Self {
            url,
            state,
            _server,
        }
    }

    /// Register a Plex token with a specific user. Login with the token issues
    /// that user's session.
    pub fn add_account(&self, token: &str, user: SeerrUser) {
        let mut state = self.state.lock().unwrap();
        let session_id = format!("sess{}", state.next_session);
        state.next_session += 1;
        state
            .token_to_session
            .insert(token.to_owned(), session_id.clone());
        state
            .sessions
            .insert(session_id, SessionData { user, ended: false });
    }

    /// Register a local account. Seerr lowercases the email itself, so the
    /// account is stored under the lowercased address and a sign-in in any
    /// case finds it.
    pub fn add_local_account(&self, email: &str, password: &str, user: SeerrUser) {
        self.state.lock().unwrap().local_accounts.insert(
            email.to_lowercase(),
            LocalAccount {
                password: password.to_owned(),
                user,
            },
        );
    }

    /// `GET /api/v1/settings/public` answers with this JSON.
    pub fn set_public_settings(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.force_settings = None;
        state.settings_json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/settings/public`,
    /// so a test can make the read fail or hang.
    pub fn force_public_settings(&self, status: u16, body: &str) {
        self.state.lock().unwrap().force_settings = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Delay every `GET /api/v1/settings/public` answer by `millis`.
    pub fn set_settings_delay(&self, millis: u64) {
        self.state.lock().unwrap().settings_delay = Some(millis);
    }

    pub fn settings_request_count(&self) -> usize {
        self.state.lock().unwrap().settings_requests
    }

    /// Force the status and body returned by `POST /api/v1/auth/local`.
    pub fn force_local_login(&self, status: u16, body: &str) {
        self.state.lock().unwrap().force_local_login = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Delay every `POST /api/v1/auth/local` answer by `millis`.
    pub fn set_local_login_delay(&self, millis: u64) {
        self.state.lock().unwrap().local_login_delay = Some(millis);
    }

    pub fn local_login_requests(&self) -> Vec<SeerrRequest> {
        self.state.lock().unwrap().local_login_requests.clone()
    }

    pub fn local_login_request_count(&self) -> usize {
        self.state.lock().unwrap().local_login_requests.len()
    }

    /// Force the status and body returned by `POST /api/v1/auth/plex`.
    pub fn force_login(&self, status: u16, body: &str) {
        self.state.lock().unwrap().force_login = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Force the status and body returned by `GET /api/v1/auth/me`.
    pub fn force_me(&self, status: u16, body: &str) {
        self.state.lock().unwrap().force_me = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    pub fn clear_forced(&self) {
        let mut state = self.state.lock().unwrap();
        state.force_login = None;
        state.force_me = None;
        state.force_settings = None;
        state.force_local_login = None;
    }

    /// End the session issued for `token`, so `/auth/me` reports 403.
    pub fn end_session(&self, token: &str) {
        let mut state = self.state.lock().unwrap();
        if let Some(session_id) = state.token_to_session.get(token).cloned()
            && let Some(session) = state.sessions.get_mut(&session_id)
        {
            session.ended = true;
        }
    }

    /// End every session.
    pub fn end_all_sessions(&self) {
        let mut state = self.state.lock().unwrap();
        for session in state.sessions.values_mut() {
            session.ended = true;
        }
    }

    pub fn login_requests(&self) -> Vec<SeerrRequest> {
        self.state.lock().unwrap().login_requests.clone()
    }

    pub fn me_requests(&self) -> Vec<SeerrRequest> {
        self.state.lock().unwrap().me_requests.clone()
    }

    pub fn login_request_count(&self) -> usize {
        self.state.lock().unwrap().login_requests.len()
    }

    pub fn me_request_count(&self) -> usize {
        self.state.lock().unwrap().me_requests.len()
    }

    pub fn clear_requests(&self) {
        let mut state = self.state.lock().unwrap();
        state.login_requests.clear();
        state.me_requests.clear();
        state.settings_requests = 0;
        state.local_login_requests.clear();
    }

    /// The session id currently issued for `token`, if any.
    pub fn session_for(&self, token: &str) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .token_to_session
            .get(token)
            .cloned()
    }

    /// `GET /api/v1/search` answers with this JSON. Clears any queued or
    /// forced answers for it.
    pub fn set_search(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.search.clear_answers();
        state.search.forced = None;
        state.search.json = Some(json);
    }

    /// `GET /api/v1/search` answers with this JSON when its `query`
    /// parameter equals `query`, whatever else it is configured with.
    pub fn set_search_answer(&self, query: &str, json: Value) {
        self.state
            .lock()
            .unwrap()
            .search
            .by_query
            .insert(query.to_owned(), json);
    }

    /// Delay every search answer by `millis`. Off by default.
    pub fn set_search_delay(&self, millis: u64) {
        self.state.lock().unwrap().search_delay = Some(millis);
    }

    /// The most searches that were in progress at once.
    pub fn max_searches_in_flight(&self) -> usize {
        self.state.lock().unwrap().search_peak
    }

    /// `GET /api/v1/movie/{id}` answers with this JSON.
    pub fn set_movie(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.movie.clear_answers();
        state.movie.forced = None;
        state.movie.json = Some(json);
    }

    /// `GET /api/v1/tv/{id}` answers with this JSON.
    pub fn set_tv(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.tv.clear_answers();
        state.tv.forced = None;
        state.tv.json = Some(json);
    }

    /// `GET /api/v1/movie/{id}` answers with this JSON for this id, ahead
    /// of the endpoint's general answer. An `id` missing from the JSON is
    /// filled in from the path.
    pub fn set_movie_for(&self, id: u64, json: Value) {
        self.state.lock().unwrap().movie.by_id.insert(
            id,
            (
                Forced {
                    status: 200,
                    body: json.to_string(),
                },
                true,
            ),
        );
    }

    /// `GET /api/v1/tv/{id}` answers with this JSON for this id, ahead of
    /// the endpoint's general answer. An `id` missing from the JSON is
    /// filled in from the path.
    pub fn set_tv_for(&self, id: u64, json: Value) {
        self.state.lock().unwrap().tv.by_id.insert(
            id,
            (
                Forced {
                    status: 200,
                    body: json.to_string(),
                },
                true,
            ),
        );
    }

    /// Force the status and body returned by `GET /api/v1/movie/{id}` for
    /// this id. The body passes through as it is, so a test can send a
    /// wrong or missing id on purpose.
    pub fn force_movie_for(&self, id: u64, status: u16, body: &str) {
        self.state.lock().unwrap().movie.by_id.insert(
            id,
            (
                Forced {
                    status,
                    body: body.to_owned(),
                },
                false,
            ),
        );
    }

    /// Force the status and body returned by `GET /api/v1/tv/{id}` for
    /// this id. The body passes through as it is, so a test can send a
    /// wrong or missing id on purpose.
    pub fn force_tv_for(&self, id: u64, status: u16, body: &str) {
        self.state.lock().unwrap().tv.by_id.insert(
            id,
            (
                Forced {
                    status,
                    body: body.to_owned(),
                },
                false,
            ),
        );
    }

    /// `POST /api/v1/request` answers 201 with this JSON.
    pub fn set_request(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.request.clear_answers();
        state.request.forced = None;
        state.request.json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/search`.
    pub fn force_search(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.search.clear_answers();
        state.search.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Force the status and body returned by `GET /api/v1/movie/{id}`.
    pub fn force_movie(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.movie.clear_answers();
        state.movie.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Force the status and body returned by `GET /api/v1/tv/{id}`.
    pub fn force_tv(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.tv.clear_answers();
        state.tv.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Force the status and body returned by `POST /api/v1/request`.
    pub fn force_request(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.request.clear_answers();
        state.request.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// The answers `POST /api/v1/request` gives to the next calls, in
    /// order, before falling back to whatever else is configured.
    pub fn queue_request(&self, responses: Vec<(u16, &str)>) {
        self.state.lock().unwrap().request.queue = responses
            .into_iter()
            .map(|(status, body)| Forced {
                status,
                body: body.to_owned(),
            })
            .collect();
    }

    /// `GET /api/v1/service/radarr` answers with this JSON. Clears any queued
    /// or forced answers for it.
    pub fn set_service_radarr(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.service_radarr.clear_answers();
        state.service_radarr.forced = None;
        state.service_radarr.json = Some(json);
    }

    /// `GET /api/v1/service/sonarr` answers with this JSON. Clears any queued
    /// or forced answers for it.
    pub fn set_service_sonarr(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.service_sonarr.clear_answers();
        state.service_sonarr.forced = None;
        state.service_sonarr.json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/service/radarr`.
    pub fn force_service_radarr(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.service_radarr.clear_answers();
        state.service_radarr.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// Force the status and body returned by `GET /api/v1/service/sonarr`.
    pub fn force_service_sonarr(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.service_sonarr.clear_answers();
        state.service_sonarr.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// `GET /api/v1/request` (the list) answers with this JSON.
    pub fn set_request_list(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.request_list.clear_answers();
        state.request_list.forced = None;
        state.request_list.json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/request`.
    pub fn force_request_list(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.request_list.clear_answers();
        state.request_list.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// `GET /api/v1/request/{id}` (one request) answers with this JSON.
    pub fn set_request_one(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.request_one.clear_answers();
        state.request_one.forced = None;
        state.request_one.json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/request/{id}`.
    pub fn force_request_one(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.request_one.clear_answers();
        state.request_one.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// `GET /api/v1/service/{type}/{id}` answers with this JSON. Clears any
    /// queued or forced answers for it.
    pub fn set_service_details(&self, json: Value) {
        let mut state = self.state.lock().unwrap();
        state.service_details.clear_answers();
        state.service_details.forced = None;
        state.service_details.json = Some(json);
    }

    /// Force the status and body returned by `GET /api/v1/service/{type}/{id}`.
    pub fn force_service_details(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.service_details.clear_answers();
        state.service_details.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// The answers `GET /api/v1/search` gives to the next calls, in order,
    /// before falling back to whatever else it is configured with.
    pub fn queue_search(&self, responses: Vec<(u16, &str)>) {
        self.state.lock().unwrap().search.queue = responses
            .into_iter()
            .map(|(status, body)| Forced {
                status,
                body: body.to_owned(),
            })
            .collect();
    }

    /// Every call a tool made to the fake Seerr's endpoints, in order.
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.state.lock().unwrap().tool_calls.clone()
    }

    pub fn clear_tool_calls(&self) {
        self.state.lock().unwrap().tool_calls.clear();
    }

    /// Make `GET /api/v1/movie/{id}` answer with a 302 to `location`.
    pub fn redirect_movie(&self, location: &str) {
        self.state.lock().unwrap().movie.redirect = Some(location.to_owned());
    }

    /// Make `POST /api/v1/request` answer with a 302 to `location`.
    pub fn redirect_request(&self, location: &str) {
        self.state.lock().unwrap().request.redirect = Some(location.to_owned());
    }

    /// Record the next `POST /api/v1/request`, then drop its connection
    /// without answering, as a broken proxy or Seerr would.
    pub fn drop_request_connection(&self) {
        self.state.lock().unwrap().drop_request = true;
    }

    /// Record the nth call to `POST /api/v1/request` (1-based), then drop
    /// its connection without answering, as a broken proxy or Seerr would.
    pub fn drop_request_on_call(&self, call: usize) {
        self.state.lock().unwrap().drop_request_at = Some(call);
    }

    /// Delay every movie and TV details answer by `millis`. Off by default.
    pub fn set_details_delay(&self, millis: u64) {
        self.state.lock().unwrap().details_delay = Some(millis);
    }

    /// The most movie and TV details calls that were in progress at once.
    pub fn max_details_in_flight(&self) -> usize {
        self.state.lock().unwrap().details_peak
    }

    /// Force the status and body returned by the approve, decline and delete
    /// endpoints. Delete's success is 204 with an empty body.
    pub fn force_manage(&self, status: u16, body: &str) {
        let mut state = self.state.lock().unwrap();
        state.manage.clear_answers();
        state.manage.forced = Some(Forced {
            status,
            body: body.to_owned(),
        });
    }

    /// The answers the approve, decline and delete endpoints give to the next
    /// calls, in order, before falling back to whatever else is configured.
    pub fn queue_manage(&self, responses: Vec<(u16, &str)>) {
        self.state.lock().unwrap().manage.queue = responses
            .into_iter()
            .map(|(status, body)| Forced {
                status,
                body: body.to_owned(),
            })
            .collect();
    }

    /// Record the next call to one of the manage endpoints, then drop its
    /// connection without answering, as a broken proxy or Seerr would.
    pub fn drop_manage_connection(&self) {
        let mut state = self.state.lock().unwrap();
        state.drop_manage_at = Some(state.manage_calls + 1);
    }

    /// Answer the manage calls as configured, then drop the connection on
    /// the nth call to one of them, as a broken proxy or Seerr would.
    pub fn drop_manage_on_call(&self, call: usize) {
        self.state.lock().unwrap().drop_manage_at = Some(call);
    }
}

async fn seerr_login(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let token: String = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("authToken")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let mut state = state.lock().unwrap();
    state.login_requests.push(SeerrRequest {
        cookie: headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: Some(body),
    });
    if let Some(forced) = &state.force_login {
        return forced_response(forced);
    }
    let session_id = match state.token_to_session.get(&token) {
        Some(session_id) => session_id.clone(),
        None => {
            let session_id = format!("sess{}", state.next_session);
            let user_id = state.next_session;
            state.next_session += 1;
            state
                .token_to_session
                .insert(token.clone(), session_id.clone());
            state.sessions.insert(
                session_id.clone(),
                SessionData {
                    user: SeerrUser::new(user_id, &token, &format!("{token}@example.com")),
                    ended: false,
                },
            );
            session_id
        }
    };
    let cookie = format!("connect.sid=s%3A{session_id}.sig; Path=/; HttpOnly");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "success": true })),
    )
        .into_response()
}

/// `GET /api/v1/settings/public`. Counts the read so a test can see how often
/// the app asks, and can be forced or delayed to make the read fail or hang.
async fn seerr_settings_public(State(state): State<Arc<Mutex<SeerrState>>>) -> Response {
    let (settings, forced, delay) = {
        let mut state = state.lock().unwrap();
        state.settings_requests += 1;
        (
            state.settings_json.clone(),
            state.force_settings.clone(),
            state.settings_delay,
        )
    };
    if let Some(millis) = delay {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
    if let Some(forced) = &forced {
        return forced_response(forced);
    }
    (
        StatusCode::OK,
        Json(settings.unwrap_or_else(default_public_settings)),
    )
        .into_response()
}

/// `POST /api/v1/auth/local`. Records the raw body so a test can check exactly
/// what the app sent. The answer is worked out under the lock, which is
/// released before any delay, so concurrent sign-ins really overlap.
async fn seerr_local_login(State(state): State<Arc<Mutex<SeerrState>>>, body: String) -> Response {
    let (forced, delay, session_id) = {
        let mut state = state.lock().unwrap();
        state.local_login_requests.push(SeerrRequest {
            cookie: None,
            body: Some(body.clone()),
        });
        if let Some(forced) = &state.force_local_login {
            (Some(forced.clone()), state.local_login_delay, None)
        } else {
            let parsed = serde_json::from_str::<Value>(&body).ok();
            // Seerr lowercases the email itself, so a sign-in in any case
            // finds the account.
            let email = parsed
                .as_ref()
                .and_then(|value| value.get("email"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_lowercase();
            let password = parsed
                .as_ref()
                .and_then(|value| value.get("password"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            // The account is cloned out so the lock's borrow ends before the
            // session is written.
            let account = state.local_accounts.get(&email).cloned();
            let session_id = match account.filter(|account| account.password == password) {
                Some(account) => {
                    let session_id = format!("sess{}", state.next_session);
                    state.next_session += 1;
                    state.sessions.insert(
                        session_id.clone(),
                        SessionData {
                            user: account.user,
                            ended: false,
                        },
                    );
                    Some(session_id)
                }
                None => None,
            };
            (None, state.local_login_delay, session_id)
        }
    };
    if let Some(millis) = delay {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
    if let Some(forced) = &forced {
        return forced_response(forced);
    }
    match session_id {
        Some(session_id) => {
            let cookie = format!("connect.sid=s%3A{session_id}.sig; Path=/; HttpOnly");
            (
                StatusCode::OK,
                [(header::SET_COOKIE, cookie)],
                Json(json!({ "success": true })),
            )
                .into_response()
        }
        // A wrong email address or password, exactly as Seerr answers it.
        None => (StatusCode::FORBIDDEN, SEERR_LOCAL_FORBIDDEN_BODY).into_response(),
    }
}

async fn seerr_me(State(state): State<Arc<Mutex<SeerrState>>>, headers: HeaderMap) -> Response {
    let mut state = state.lock().unwrap();
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    state.me_requests.push(SeerrRequest {
        cookie: cookie.clone(),
        body: None,
    });
    if let Some(forced) = &state.force_me {
        return forced_response(forced);
    }
    let session_id = cookie
        .as_deref()
        .and_then(extract_connect_sid)
        .and_then(|sid| {
            sid.strip_prefix("s%3A")
                .and_then(|rest| rest.split('.').next())
                .map(str::to_owned)
        });
    match session_id.and_then(|id| state.sessions.get(&id)) {
        Some(session) if !session.ended => {
            (StatusCode::OK, Json(session.user.json())).into_response()
        }
        _ => (StatusCode::FORBIDDEN, SEERR_FORBIDDEN_BODY).into_response(),
    }
}

fn forced_response(forced: &Forced) -> Response {
    let status = StatusCode::from_u16(forced.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, forced.body.clone()).into_response()
}

fn record_tool_call(
    state: &Arc<Mutex<SeerrState>>,
    method: &str,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    body: Option<String>,
) {
    state.lock().unwrap().tool_calls.push(ToolCall {
        method: method.to_owned(),
        path: uri.path().to_owned(),
        query: uri.query().unwrap_or_default().to_owned(),
        cookie: headers
            .get(header::COOKIE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body,
    });
}

async fn seerr_search(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    // The query the tool sent, decoded back from its percent-encoding.
    let query = uri.query().and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == "query")
            .map(|(_, value)| value.into_owned())
    });
    search_gate(&state).await;
    let response = state
        .lock()
        .unwrap()
        .search
        .response_for_query(query.as_deref());
    search_done(&state);
    response
}

/// Marks one search in flight and waits out the configured delay. The lock
/// is not held across the sleep, so calls really overlap.
async fn search_gate(state: &Arc<Mutex<SeerrState>>) {
    let delay = {
        let mut state = state.lock().unwrap();
        state.search_in_flight += 1;
        state.search_peak = state.search_peak.max(state.search_in_flight);
        state.search_delay
    };
    if let Some(millis) = delay {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

fn search_done(state: &Arc<Mutex<SeerrState>>) {
    state.lock().unwrap().search_in_flight -= 1;
}

/// Marks one movie or TV details call in flight and waits out the configured
/// delay. The lock is not held across the sleep, so calls really overlap.
async fn details_gate(state: &Arc<Mutex<SeerrState>>) {
    let delay = {
        let mut state = state.lock().unwrap();
        state.details_in_flight += 1;
        state.details_peak = state.details_peak.max(state.details_in_flight);
        state.details_delay
    };
    if let Some(millis) = delay {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
}

fn details_done(state: &Arc<Mutex<SeerrState>>) {
    state.lock().unwrap().details_in_flight -= 1;
}

async fn seerr_movie(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<u64>,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    details_gate(&state).await;
    let response = state.lock().unwrap().movie.response_for(Some(id));
    details_done(&state);
    response
}

async fn seerr_tv(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<u64>,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    details_gate(&state).await;
    let response = state.lock().unwrap().tv.response_for(Some(id));
    details_done(&state);
    response
}

async fn seerr_request(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: String,
) -> Response {
    record_tool_call(&state, "POST", &uri, &headers, Some(body));
    // The guard is dropped before the panic below, so a dropped connection
    // can't poison the state other calls share.
    let dropping = {
        let mut state = state.lock().unwrap();
        state.request_calls += 1;
        let dropping = state.drop_request || state.drop_request_at == Some(state.request_calls);
        if state.drop_request_at == Some(state.request_calls) {
            state.drop_request_at = None;
        }
        dropping
    };
    if dropping {
        // Panicking kills this connection's task, so the socket closes
        // without a response: the app sees a connection failure.
        panic!("fake Seerr is dropping the connection on purpose");
    }
    state.lock().unwrap().request.response()
}

async fn seerr_request_list(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    state.lock().unwrap().request_list.response()
}

async fn seerr_request_one(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    state.lock().unwrap().request_one.response()
}

/// `POST /api/v1/request/{id}/approve` and `/decline`.
async fn seerr_manage(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: String,
) -> Response {
    record_tool_call(&state, "POST", &uri, &headers, Some(body));
    manage_response(&state)
}

/// `DELETE /api/v1/request/{id}`.
async fn seerr_delete(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "DELETE", &uri, &headers, None);
    manage_response(&state)
}

fn manage_response(state: &Arc<Mutex<SeerrState>>) -> Response {
    // The guard is dropped before the panic below, so a dropped connection
    // can't poison the state other calls share.
    let dropping = {
        let mut state = state.lock().unwrap();
        state.manage_calls += 1;
        let dropping = state.drop_manage_at == Some(state.manage_calls);
        if dropping {
            state.drop_manage_at = None;
        }
        dropping
    };
    if dropping {
        // Panicking kills this connection's task, so the socket closes
        // without a response: the app sees a connection failure.
        panic!("fake Seerr is dropping the connection on purpose");
    }
    state.lock().unwrap().manage.response()
}

async fn seerr_service_radarr(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    state.lock().unwrap().service_radarr.response()
}

async fn seerr_service_sonarr(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    state.lock().unwrap().service_sonarr.response()
}

async fn seerr_service_details(
    State(state): State<Arc<Mutex<SeerrState>>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    record_tool_call(&state, "GET", &uri, &headers, None);
    state.lock().unwrap().service_details.response()
}

fn extract_connect_sid(cookie: &str) -> Option<&str> {
    cookie.split(';').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name.trim() == "connect.sid").then(|| value.trim())
    })
}

// ---------------------------------------------------------------------------
// Server startup
// ---------------------------------------------------------------------------

async fn spawn(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("fake server runs");
    });
    (format!("http://{addr}"), server)
}

/// A `SEERR_URL` that nothing listens on, so connections are refused.
pub fn closed_seerr_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

// ---------------------------------------------------------------------------
// App builder
// ---------------------------------------------------------------------------

/// Build the seerrvant-mcp router against the given Seerr and Plex addresses.
pub fn build_router(
    seerr_url: &str,
    plex_url: &str,
    customize: impl FnOnce(&mut Config),
) -> Router {
    let mut config = Config::new(seerr_url, PUBLIC_URL, 0).expect("valid config");
    config.plex_url = plex_url.to_owned();
    config.plex_wait = Duration::from_millis(100);
    customize(&mut config);
    seerrvant_mcp::app(config).expect("app builds")
}

/// The fakes plus a router wired to them.
pub struct Env {
    pub plex: FakePlex,
    pub seerr: FakeSeerr,
    pub router: Router,
}

impl Env {
    pub async fn new() -> Self {
        let plex = FakePlex::start().await;
        let seerr = FakeSeerr::start().await;
        let router = build_router(&seerr.url, &plex.url, |_| {});
        Self {
            plex,
            seerr,
            router,
        }
    }
}

// ---------------------------------------------------------------------------
// Sign-in flow helpers
// ---------------------------------------------------------------------------

/// The pieces of a consent page needed to continue the sign-in.
#[derive(Clone)]
pub struct Consent {
    pub cookie: String,
    pub id: String,
    pub form_token: String,
}

/// GET `/oauth/authorize` and parse the consent page's cookie and hidden fields.
pub async fn start_authorize(
    router: &Router,
    redirect_uri: &str,
    challenge: &str,
    state: Option<&str>,
    resource: Option<&str>,
) -> Captured {
    let mut params: Vec<(&str, &str)> = vec![
        ("client_id", CLIENT_ID),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    if let Some(state) = state {
        params.push(("state", state));
    }
    if let Some(resource) = resource {
        params.push(("resource", resource));
    }
    let uri = format!("/oauth/authorize?{}", form_body(&params));
    send(router, request(Method::GET, &uri)).await
}

/// Parse a consent page into its cookie, sign-in id and form token.
pub fn parse_consent(page: &Captured) -> Consent {
    Consent {
        cookie: browser_cookie(page).expect("consent page sets the browser cookie"),
        id: hidden(page, "id").expect("consent page has an id field"),
        form_token: hidden(page, "form_token").expect("consent page has a form_token field"),
    }
}

/// The value of the `__Host-seerrvant-mcp-browser` cookie, if set.
pub fn browser_cookie(page: &Captured) -> Option<String> {
    for cookie in page.set_cookies() {
        if let Some(rest) = cookie.strip_prefix(&format!("{BROWSER_COOKIE}=")) {
            return Some(rest.split(';').next().unwrap().to_owned());
        }
    }
    None
}

/// The value of a hidden form input named `name`.
pub fn hidden(page: &Captured, name: &str) -> Option<String> {
    let marker = format!("name=\"{name}\" value=\"");
    let start = page.body.find(&marker)? + marker.len();
    let rest = &page.body[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

/// The name of the cookie that ties a sign-in to one browser.
pub const BROWSER_COOKIE: &str = "__Host-seerrvant-mcp-browser";

/// POST `/oauth/authorize` with the consent form.
pub async fn submit_consent(
    router: &Router,
    cookie: &str,
    id: &str,
    form_token: &str,
    action: &str,
) -> Captured {
    let body = form_body(&[("id", id), ("form_token", form_token), ("action", action)]);
    let mut req = request(Method::POST, "/oauth/authorize");
    *req.body_mut() = Body::from(body);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    req.headers_mut().insert(
        header::COOKIE,
        format!("{BROWSER_COOKIE}={cookie}").parse().unwrap(),
    );
    send(router, req).await
}

/// Submit consent without a browser cookie (for rejection tests).
pub async fn submit_consent_raw(router: &Router, body: &str, cookie: Option<&str>) -> Captured {
    let mut req = request(Method::POST, "/oauth/authorize");
    *req.body_mut() = Body::from(body.to_owned());
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    if let Some(cookie) = cookie {
        req.headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
    }
    send(router, req).await
}

/// GET `/oauth/plex/callback?id=...` with the browser cookie.
pub async fn follow_callback(router: &Router, cookie: &str, id: &str) -> Captured {
    let uri = format!("/oauth/plex/callback?id={id}");
    send(
        router,
        get_cookie(&uri, &format!("{BROWSER_COOKIE}={cookie}")),
    )
    .await
}

/// GET `/oauth/plex/callback?id=...` with an explicit cookie header value.
pub async fn follow_callback_cookie(
    router: &Router,
    cookie_header: Option<&str>,
    id: &str,
) -> Captured {
    let uri = format!("/oauth/plex/callback?id={id}");
    let mut req = request(Method::GET, &uri);
    if let Some(cookie) = cookie_header {
        req.headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
    }
    send(router, req).await
}

/// POST `/oauth/token` to exchange an authorization code.
pub async fn exchange_code(
    router: &Router,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Captured {
    exchange_code_with(router, code, verifier, redirect_uri, CLIENT_ID).await
}

pub async fn exchange_code_with(
    router: &Router,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client_id: &str,
) -> Captured {
    let body = form_body(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ]);
    let mut req = request(Method::POST, "/oauth/token");
    *req.body_mut() = Body::from(body);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    send(router, req).await
}

/// POST `/oauth/token` with arbitrary form params (for refresh and error tests).
pub async fn token_request(router: &Router, params: &[(&str, &str)]) -> Captured {
    let body = form_body(params);
    let mut req = request(Method::POST, "/oauth/token");
    *req.body_mut() = Body::from(body);
    req.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    send(router, req).await
}

/// A completed browser sign-in: the code Claude receives and the PKCE verifier
/// that unlocks it.
pub struct AuthorizedCode {
    pub code: String,
    pub verifier: String,
    pub redirect_uri: String,
}

/// Run authorize -> consent -> callback for `plex_token`, returning the code.
/// Asserts each step succeeds.
pub async fn authorize_for_code(env: &Env, router: &Router, plex_token: &str) -> AuthorizedCode {
    env.plex.set_default_token(Some(plex_token));
    let (verifier, challenge) = pkce();
    let page = start_authorize(
        router,
        CLAUDE_REDIRECT,
        &challenge,
        Some(DEFAULT_STATE),
        None,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK, "consent page shown");
    let consent = parse_consent(&page);

    let consent_response = submit_consent(
        router,
        &consent.cookie,
        &consent.id,
        &consent.form_token,
        "continue",
    )
    .await;
    assert_eq!(
        consent_response.status,
        StatusCode::SEE_OTHER,
        "consent redirects to Plex"
    );

    let callback = follow_callback(router, &consent.cookie, &consent.id).await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "callback redirects to the client"
    );
    let code = callback
        .redirect_params()
        .into_iter()
        .find(|(name, _)| name == "code")
        .expect("callback returns a code")
        .1;

    AuthorizedCode {
        code,
        verifier,
        redirect_uri: CLAUDE_REDIRECT.to_owned(),
    }
}

/// Run a complete sign-in for `plex_token` and return the access token.
pub async fn sign_in(env: &Env, router: &Router, plex_token: &str) -> String {
    let authorized = authorize_for_code(env, router, plex_token).await;
    let token = exchange_code(
        router,
        &authorized.code,
        &authorized.verifier,
        &authorized.redirect_uri,
    )
    .await;
    assert_eq!(token.status, StatusCode::OK, "code exchanged for a token");
    token
        .json()
        .get("access_token")
        .and_then(Value::as_str)
        .expect("access token present")
        .to_owned()
}

/// Decode an access token back into the `connect.sid` cookie value it carries.
pub fn token_to_cookie(token: &str) -> String {
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .expect("access token is base64url");
    String::from_utf8(bytes).expect("access token decodes to the cookie value")
}

/// A JSON-RPC `initialize` request to `/mcp` with the given bearer token.
pub fn mcp_initialize_request(token: Option<&str>) -> Request<Body> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "seerrvant-mcp-tests", "version": "1.0.0" },
        },
    });
    let mut req = request(Method::POST, "/mcp");
    *req.body_mut() = Body::from(body.to_string());
    let headers = req.headers_mut();
    headers.insert(header::HOST, HOST.parse().unwrap());
    headers.insert(
        header::ACCEPT,
        "application/json, text/event-stream".parse().unwrap(),
    );
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    if let Some(token) = token {
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
    }
    req
}

/// Call `/mcp` with `initialize` and the given bearer token.
pub async fn mcp_initialize(router: &Router, token: Option<&str>) -> Captured {
    send(router, mcp_initialize_request(token)).await
}

/// Call `/mcp` with `initialize` and a raw (possibly malformed) Authorization
/// header value.
pub async fn mcp_initialize_raw_auth(router: &Router, authorization: &str) -> Captured {
    let mut req = mcp_initialize_request(None);
    req.headers_mut()
        .insert(header::AUTHORIZATION, authorization.parse().unwrap());
    send(router, req).await
}

/// Call `/mcp` with `tools/call` for `name` and the given arguments, as the
/// user holding `token`. Returns the JSON-RPC envelope.
pub async fn mcp_call_tool(router: &Router, token: &str, name: &str, arguments: Value) -> Captured {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let mut req = request(Method::POST, "/mcp");
    *req.body_mut() = Body::from(body.to_string());
    let headers = req.headers_mut();
    headers.insert(header::HOST, HOST.parse().unwrap());
    headers.insert(
        header::ACCEPT,
        "application/json, text/event-stream".parse().unwrap(),
    );
    headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    send(router, req).await
}

/// A fresh environment with `plex_token` signed in: the env and the
/// caller's access token.
pub async fn signed_in(plex_token: &str) -> (Env, String) {
    let env = Env::new().await;
    let token = sign_in(&env, &env.router, plex_token).await;
    (env, token)
}

/// The exact `Cookie` header the app sends for `access_token`: the token is
/// the base64url of the session cookie's value.
pub fn session_cookie(access_token: &str) -> String {
    format!("connect.sid={}", token_to_cookie(access_token))
}

/// The `result` of a tools/call envelope, with the envelope in the panic.
pub fn result_of(captured: &Captured) -> Value {
    let envelope = captured.json();
    envelope
        .get("result")
        .cloned()
        .unwrap_or_else(|| panic!("expected a tool result, got: {envelope}"))
}

/// The structured content of a tool result.
pub fn structured(result: &Value) -> Value {
    result
        .get("structuredContent")
        .cloned()
        .expect("structured content")
}

/// The text of a tool result's content blocks, joined.
pub fn content_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .expect("content blocks")
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

use std::collections::HashMap;
use std::time::Duration;

use auth_protocol::{
    BuildProfile, ErrorCode, ErrorResponse, HealthResponse, ProtocolError, RedeemAuthRequest,
    RedeemAuthResponse, StartAuthRequest, StartAuthResponse, AUTHORIZE_PATH, CALLBACK_PATH,
    HEALTH_PATH, PROTOCOL_VERSION, REDEEM_PATH, START_PATH,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use worker::wasm_bindgen::JsCast;
use worker::wasm_bindgen::JsValue;
use worker::wasm_bindgen_futures::spawn_local;
use worker::{
    durable_object, event, AbortController, Context, Date, Delay, DurableObject, Env, Fetch,
    Headers, Method, Request, RequestInit, RequestRedirect, Response, Result, SqlStorageValue,
    State,
};

use crate::flow::{
    build_desktop_redirect_url, build_error_page, build_handoff_page,
    build_instapaper_authorize_url, build_token_request_body, parse_token_response,
    protocol_error_status, sha256_hex, validate_redeem_inputs, validate_start_inputs,
    AttemptStatus, AuthTransaction, CallbackOutcome, RedeemClaim, ATTEMPT_TTL_SECONDS,
    INSTAPAPER_TOKEN_URL,
};

const SESSION_COOKIE: &str = "cauldron_oauth_session";
const SESSION_COOKIE_PATH: &str = "/";
const TOKEN_EXCHANGE_TIMEOUT_SECONDS: u64 = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalAck {}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalStart {
    attempt_id: String,
    challenge: String,
    build_profile: BuildProfile,
    created_at: u64,
    expires_at: u64,
    launch_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalAuthorize {
    launch_token: String,
    session_token: String,
    oauth_state: String,
    now: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalCallback {
    oauth_state: String,
    session_token: String,
    code: Option<String>,
    denied: bool,
    handoff_token: String,
    now: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalClaim {
    handoff_token: String,
    verifier: String,
    now: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalAuthorizeResponse {
    expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalCallbackResponse {
    build_profile: BuildProfile,
    denied: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InternalClaimResponse {
    outcome: String,
    code: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StoredRow {
    record: String,
}

fn worker_now_seconds() -> u64 {
    Date::now().as_millis() / 1000
}

fn random_bytes(length: usize) -> Result<Vec<u8>> {
    let global = worker::js_sys::global();
    let crypto = worker::js_sys::Reflect::get(&global, &JsValue::from_str("crypto"))?;
    let function = worker::js_sys::Reflect::get(&crypto, &JsValue::from_str("getRandomValues"))?;
    let function = function.dyn_into::<worker::js_sys::Function>()?;
    let array = worker::js_sys::Uint8Array::new_with_length(length as u32);
    function.call1(&crypto, &array)?;
    Ok(array.to_vec())
}

fn random_token(byte_length: usize) -> Result<String> {
    Ok(hex::encode(random_bytes(byte_length)?))
}

fn public_origin(env: &Env) -> Result<String, ProtocolError> {
    let origin = env
        .var("BROKER_PUBLIC_ORIGIN")
        .map_err(|_| {
            ProtocolError::new(
                ErrorCode::InternalError,
                "Broker configuration is incomplete",
            )
        })?
        .to_string();
    let origin = origin.trim_end_matches('/').to_string();
    if origin.is_empty() {
        return Err(ProtocolError::new(
            ErrorCode::InternalError,
            "Broker configuration is incomplete",
        ));
    }
    Ok(origin)
}

fn instapaper_client_id(env: &Env) -> Result<String, ProtocolError> {
    let client_id = env
        .var("INSTAPAPER_CLIENT_ID")
        .map_err(|_| {
            ProtocolError::new(
                ErrorCode::InternalError,
                "Broker configuration is incomplete",
            )
        })?
        .to_string();
    if client_id.is_empty() {
        return Err(ProtocolError::new(
            ErrorCode::InternalError,
            "Broker configuration is incomplete",
        ));
    }
    Ok(client_id)
}

fn callback_url(env: &Env) -> Result<String, ProtocolError> {
    Ok(format!("{}{}", public_origin(env)?, CALLBACK_PATH))
}

fn secure_headers(headers: &Headers) -> Result<()> {
    headers.set(
        "Cache-Control",
        "no-store, no-cache, must-revalidate, private",
    )?;
    headers.set("Pragma", "no-cache")?;
    headers.set("Expires", "0")?;
    headers.set("Referrer-Policy", "no-referrer")?;
    headers.set("X-Content-Type-Options", "nosniff")?;
    Ok(())
}

fn finish_response(response: Response) -> Result<Response> {
    secure_headers(response.headers())?;
    Ok(response)
}

fn json_response<T: Serialize>(value: &T, status: u16) -> Result<Response> {
    let response = Response::from_json(value)?.with_status(status);
    finish_response(response)
}

fn error_response(error: ProtocolError) -> Result<Response> {
    let status = protocol_error_status(error.code);
    json_response(&ErrorResponse { error }, status)
}

fn html_response(html: String, status: u16) -> Result<Response> {
    let response = Response::builder()
        .with_status(status)
        .with_header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        )?
        .from_html(html)?;
    finish_response(response)
}

fn browser_error_response(error: ProtocolError) -> Result<Response> {
    let status = protocol_error_status(error.code);
    html_response(
        build_error_page("Sign-in could not be completed. Return to Cauldron and try again."),
        status,
    )
}

async fn parse_json_body<T: DeserializeOwned>(req: &mut Request) -> Result<T, ProtocolError> {
    let body = req
        .text()
        .await
        .map_err(|_| ProtocolError::new(ErrorCode::InvalidRequest, "Invalid request body"))?;
    serde_json::from_str(&body)
        .map_err(|_| ProtocolError::new(ErrorCode::InvalidRequest, "Invalid request body"))
}

async fn read_protocol_error(mut response: Response) -> ProtocolError {
    let status = response.status_code();
    if let Ok(text) = response.text().await {
        if let Ok(parsed) = serde_json::from_str::<ErrorResponse>(&text) {
            return parsed.error;
        }
    }
    ProtocolError::new(
        ErrorCode::InternalError,
        format!("Unexpected storage response ({status})"),
    )
}

async fn enforce_rate_limit(req: &Request, env: &Env, bucket: &str) -> Result<(), ProtocolError> {
    let ip = req
        .headers()
        .get("CF-Connecting-IP")
        .ok()
        .flatten()
        .unwrap_or_else(|| "unknown".to_string());
    let limiter = env.rate_limiter("AUTH_RATE_LIMITER").map_err(|_| {
        ProtocolError::new(ErrorCode::InternalError, "Rate limiting is unavailable")
    })?;
    let outcome = limiter.limit(format!("{bucket}:{ip}")).await.map_err(|_| {
        ProtocolError::new(ErrorCode::InternalError, "Rate limiting is unavailable")
    })?;
    if !outcome.success {
        return Err(ProtocolError::new(
            ErrorCode::RateLimited,
            "Too many requests. Please try again later.",
        ));
    }
    Ok(())
}

fn query_params(req: &Request) -> Result<HashMap<String, String>, ProtocolError> {
    let url = req
        .url()
        .map_err(|_| ProtocolError::new(ErrorCode::InvalidRequest, "Invalid request URL"))?;
    let mut params = HashMap::new();
    for (key, value) in url.query_pairs() {
        if params.insert(key.to_string(), value.to_string()).is_some() {
            return Err(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Duplicate query parameter",
            ));
        }
    }
    Ok(params)
}

fn parse_cookie(req: &Request, name: &str) -> Option<String> {
    let cookies = req.headers().get("Cookie").ok().flatten()?;
    for part in cookies.split(';') {
        let mut pieces = part.trim().splitn(2, '=');
        let key = pieces.next()?.trim();
        let value = pieces.next()?.trim();
        if key == name && !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn session_cookie(attempt_id: &str, session_token: &str, secure: bool, max_age: u64) -> String {
    let mut cookie = format!(
        "{SESSION_COOKIE}={attempt_id}.{session_token}; HttpOnly; SameSite=Lax; Path={SESSION_COOKIE_PATH}; Max-Age={max_age}"
    );
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

fn clear_session_cookie(secure: bool) -> String {
    let mut cookie =
        format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Lax; Path={SESSION_COOKIE_PATH}; Max-Age=0");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

async fn call_do<T: Serialize>(
    env: &Env,
    attempt_id: &str,
    path: &str,
    body: &T,
) -> Result<Response> {
    let namespace = env.durable_object("AUTH_ATTEMPTS")?;
    let stub = namespace.get_by_name(attempt_id)?;
    let body = serde_json::to_string(body)?;
    let mut init = RequestInit::new();
    // Manual prevents redirect following; workerd rejects `redirect: "error"` when
    // constructing a Request with a body.
    init.with_method(Method::Post)
        .with_redirect(RequestRedirect::Manual)
        .with_body(Some(JsValue::from_str(&body)));
    init.headers.set("Content-Type", "application/json")?;
    let request = Request::new_with_init(&format!("https://auth-attempt.internal{path}"), &init)?;
    stub.fetch_with_request(request).await
}

async fn call_do_expect_success<T: Serialize>(
    env: &Env,
    attempt_id: &str,
    path: &str,
    body: &T,
) -> Result<(), ProtocolError> {
    match call_do(env, attempt_id, path, body).await {
        Ok(response) if response.status_code() == 200 => Ok(()),
        Ok(response) => Err(read_protocol_error(response).await),
        Err(_) => Err(ProtocolError::new(
            ErrorCode::InternalError,
            "Storage service is unavailable",
        )),
    }
}

async fn call_do_json<T: Serialize, R: DeserializeOwned>(
    env: &Env,
    attempt_id: &str,
    path: &str,
    body: &T,
) -> Result<R, ProtocolError> {
    let mut response = match call_do(env, attempt_id, path, body).await {
        Ok(response) => response,
        Err(_) => {
            return Err(ProtocolError::new(
                ErrorCode::InternalError,
                "Storage service is unavailable",
            ))
        }
    };
    if response.status_code() != 200 {
        return Err(read_protocol_error(response).await);
    }
    let text = response
        .text()
        .await
        .map_err(|_| ProtocolError::new(ErrorCode::InternalError, "Invalid storage response"))?;
    serde_json::from_str(&text)
        .map_err(|_| ProtocolError::new(ErrorCode::InternalError, "Invalid storage response"))
}

async fn exchange_authorization_code(form: &str) -> Result<RedeemAuthResponse, ProtocolError> {
    let controller = AbortController::default();
    let signal = controller.signal();
    spawn_local(async move {
        Delay::from(Duration::from_secs(TOKEN_EXCHANGE_TIMEOUT_SECONDS)).await;
        controller.abort();
    });
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_redirect(RequestRedirect::Manual)
        .with_body(Some(JsValue::from_str(form)));
    init.headers
        .set("Content-Type", "application/x-www-form-urlencoded")
        .map_err(|_| ProtocolError::new(ErrorCode::ExchangeFailed, "Token exchange failed"))?;
    init.headers
        .set("Accept", "application/json")
        .map_err(|_| ProtocolError::new(ErrorCode::ExchangeFailed, "Token exchange failed"))?;
    let request = Request::new_with_init(INSTAPAPER_TOKEN_URL, &init)
        .map_err(|_| ProtocolError::new(ErrorCode::ExchangeFailed, "Token exchange failed"))?;
    let mut response = Fetch::Request(request)
        .send_with_signal(&signal)
        .await
        .map_err(|_| ProtocolError::new(ErrorCode::ExchangeFailed, "Token exchange failed"))?;
    let status = response.status_code();
    let body = response
        .text()
        .await
        .map_err(|_| ProtocolError::new(ErrorCode::ExchangeFailed, "Token exchange failed"))?;
    parse_token_response(status, &body)
}

async fn handle_health(req: Request, env: Env) -> Result<Response> {
    if let Err(error) = enforce_rate_limit(&req, &env, "health").await {
        return error_response(error);
    }
    json_response(
        &HealthResponse {
            status: "ok".to_string(),
        },
        200,
    )
}

async fn handle_start(mut req: Request, env: Env) -> Result<Response> {
    if let Err(error) = enforce_rate_limit(&req, &env, "start").await {
        return error_response(error);
    }
    let request: StartAuthRequest = match parse_json_body(&mut req).await {
        Ok(request) => request,
        Err(error) => return error_response(error),
    };
    if request.protocol_version != PROTOCOL_VERSION {
        return error_response(ProtocolError::new(
            ErrorCode::UnsupportedProtocolVersion,
            "Unsupported protocol version",
        ));
    }
    if let Err(error) = validate_start_inputs(&request.challenge) {
        return error_response(error);
    }
    let attempt_id = random_token(16)?;
    let launch_token = random_token(32)?;
    let now = worker_now_seconds();
    let expires_at = now + ATTEMPT_TTL_SECONDS;
    let internal = InternalStart {
        attempt_id: attempt_id.clone(),
        challenge: request.challenge,
        build_profile: request.build_profile,
        created_at: now,
        expires_at,
        launch_hash: sha256_hex(&launch_token),
    };
    if let Err(error) =
        call_do_expect_success(&env, &attempt_id, "/internal/start", &internal).await
    {
        return error_response(error);
    }
    let origin = match public_origin(&env) {
        Ok(origin) => origin,
        Err(error) => return error_response(error),
    };
    let launch_url = format!(
        "{}{}?attempt={}&launch={}",
        origin,
        AUTHORIZE_PATH,
        urlencoding::encode(&attempt_id),
        urlencoding::encode(&launch_token)
    );
    json_response(
        &StartAuthResponse {
            attempt_id,
            launch_url,
            expires_at,
        },
        200,
    )
}

async fn handle_authorize(req: Request, env: Env) -> Result<Response> {
    if let Err(error) = enforce_rate_limit(&req, &env, "authorize").await {
        return browser_error_response(error);
    }
    let params = match query_params(&req) {
        Ok(params) => params,
        Err(error) => return browser_error_response(error),
    };
    let attempt_id = match params.get("attempt") {
        Some(value) if !value.is_empty() => value.clone(),
        _ => {
            return browser_error_response(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Missing authentication attempt",
            ))
        }
    };
    let launch_token = match params.get("launch") {
        Some(value) if !value.is_empty() => value.clone(),
        _ => {
            return browser_error_response(ProtocolError::new(
                ErrorCode::InvalidLaunch,
                "Invalid browser launch",
            ))
        }
    };
    let origin = match public_origin(&env) {
        Ok(origin) => origin,
        Err(error) => return browser_error_response(error),
    };
    let client_id = match instapaper_client_id(&env) {
        Ok(client_id) => client_id,
        Err(error) => return browser_error_response(error),
    };
    let redirect_uri = match callback_url(&env) {
        Ok(uri) => uri,
        Err(error) => return browser_error_response(error),
    };
    let session_token = random_token(32)?;
    let oauth_state = random_token(32)?;
    let now = worker_now_seconds();
    let internal = InternalAuthorize {
        launch_token,
        session_token: session_token.clone(),
        oauth_state: oauth_state.clone(),
        now,
    };
    let attempt: InternalAuthorizeResponse =
        match call_do_json(&env, &attempt_id, "/internal/authorize", &internal).await {
            Ok(attempt) => attempt,
            Err(error) => return browser_error_response(error),
        };
    let instapaper_url =
        match build_instapaper_authorize_url(&client_id, &redirect_uri, &oauth_state) {
            Ok(url) => url,
            Err(error) => return browser_error_response(error),
        };
    let max_age = attempt.expires_at.saturating_sub(now).max(1);
    let cookie = session_cookie(
        &attempt_id,
        &session_token,
        origin.starts_with("https://"),
        max_age,
    );
    let response = Response::builder()
        .with_status(302)
        .with_header("Location", &instapaper_url)?
        .with_header("Set-Cookie", &cookie)?
        .empty();
    finish_response(response)
}

async fn handle_callback(req: Request, env: Env) -> Result<Response> {
    if let Err(error) = enforce_rate_limit(&req, &env, "callback").await {
        return browser_error_response(error);
    }
    let origin = match public_origin(&env) {
        Ok(origin) => origin,
        Err(error) => return browser_error_response(error),
    };
    let params = match query_params(&req) {
        Ok(params) => params,
        Err(error) => return browser_error_response(error),
    };
    let oauth_state = match params.get("state") {
        Some(value) if !value.is_empty() => value.clone(),
        _ => {
            return browser_error_response(ProtocolError::new(
                ErrorCode::InvalidOAuthState,
                "Missing OAuth state",
            ))
        }
    };
    let cookie = match parse_cookie(&req, SESSION_COOKIE) {
        Some(value) => value,
        None => {
            return browser_error_response(ProtocolError::new(
                ErrorCode::BrowserSessionMismatch,
                "Missing browser session",
            ))
        }
    };
    let (attempt_id, session_token) = match cookie.split_once('.') {
        Some((attempt_id, session_token))
            if !attempt_id.is_empty() && !session_token.is_empty() =>
        {
            (attempt_id.to_string(), session_token.to_string())
        }
        _ => {
            return browser_error_response(ProtocolError::new(
                ErrorCode::BrowserSessionMismatch,
                "Invalid browser session",
            ))
        }
    };
    let code = params.get("code").cloned();
    let denied = params.contains_key("error");
    if denied && code.is_some() {
        return browser_error_response(ProtocolError::new(
            ErrorCode::InvalidRequest,
            "Invalid callback parameters",
        ));
    }
    if !denied && code.as_deref().is_none_or(|value| value.is_empty()) {
        return browser_error_response(ProtocolError::new(
            ErrorCode::InvalidRequest,
            "Missing authorization code",
        ));
    }
    let handoff_token = random_token(32)?;
    let now = worker_now_seconds();
    let internal = InternalCallback {
        oauth_state,
        session_token,
        code,
        denied,
        handoff_token: handoff_token.clone(),
        now,
    };
    let outcome: InternalCallbackResponse =
        match call_do_json(&env, &attempt_id, "/internal/callback", &internal).await {
            Ok(outcome) => outcome,
            Err(error) => return browser_error_response(error),
        };
    let desktop_uri = match build_desktop_redirect_url(outcome.build_profile, &handoff_token) {
        Ok(uri) => uri,
        Err(error) => return browser_error_response(error),
    };
    let mut response = html_response(build_handoff_page(&desktop_uri, outcome.denied), 200)?;
    response.headers_mut().set("Location", &desktop_uri)?;
    response.headers_mut().append(
        "Set-Cookie",
        &clear_session_cookie(origin.starts_with("https://")),
    )?;
    Ok(response)
}

async fn handle_redeem(mut req: Request, env: Env) -> Result<Response> {
    if let Err(error) = enforce_rate_limit(&req, &env, "redeem").await {
        return error_response(error);
    }
    let request: RedeemAuthRequest = match parse_json_body(&mut req).await {
        Ok(request) => request,
        Err(error) => return error_response(error),
    };
    if request.protocol_version != PROTOCOL_VERSION {
        return error_response(ProtocolError::new(
            ErrorCode::UnsupportedProtocolVersion,
            "Unsupported protocol version",
        ));
    }
    if let Err(error) =
        validate_redeem_inputs(&request.attempt_id, &request.handoff, &request.verifier)
    {
        return error_response(error);
    }
    let now = worker_now_seconds();
    let internal = InternalClaim {
        handoff_token: request.handoff,
        verifier: request.verifier,
        now,
    };
    let claim: InternalClaimResponse = match call_do_json(
        &env,
        &request.attempt_id,
        "/internal/redeem/claim",
        &internal,
    )
    .await
    {
        Ok(claim) => claim,
        Err(error) => return error_response(error),
    };
    if claim.outcome == "denied" {
        return error_response(ProtocolError::new(
            ErrorCode::AuthorizationDenied,
            "The user denied the authorization request",
        ));
    }
    let code = match claim.code {
        Some(code) if !code.is_empty() => code,
        _ => {
            return error_response(ProtocolError::new(
                ErrorCode::InternalError,
                "Storage response is incomplete",
            ))
        }
    };
    let client_id = match instapaper_client_id(&env) {
        Ok(client_id) => client_id,
        Err(error) => return error_response(error),
    };
    let client_secret = match env.secret("INSTAPAPER_CLIENT_SECRET") {
        Ok(secret) => secret.to_string(),
        Err(_) => {
            return error_response(ProtocolError::new(
                ErrorCode::InternalError,
                "Broker configuration is incomplete",
            ))
        }
    };
    let redirect_uri = match callback_url(&env) {
        Ok(uri) => uri,
        Err(error) => return error_response(error),
    };
    let form = build_token_request_body(&client_id, &client_secret, &redirect_uri, &code);
    let redemption = exchange_authorization_code(&form).await;
    let cleanup = call_do_expect_success(
        &env,
        &request.attempt_id,
        "/internal/redeem/complete",
        &InternalAck {},
    )
    .await;
    match (redemption, cleanup) {
        (Ok(response), Ok(())) => json_response(&response, 200),
        (Err(error), _) => error_response(error),
        (Ok(_), Err(_)) => error_response(ProtocolError::new(
            ErrorCode::InternalError,
            "Failed to finalize authentication",
        )),
    }
}

#[event(fetch)]
pub async fn main(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    match (req.method(), req.path().as_str()) {
        (Method::Get, HEALTH_PATH) => handle_health(req, env).await,
        (Method::Post, START_PATH) => handle_start(req, env).await,
        (Method::Get, AUTHORIZE_PATH) => handle_authorize(req, env).await,
        (Method::Get, CALLBACK_PATH) => handle_callback(req, env).await,
        (Method::Post, REDEEM_PATH) => handle_redeem(req, env).await,
        _ => finish_response(Response::error("Not Found", 404)?),
    }
}

#[durable_object]
pub struct AuthAttempt {
    state: State,
}

impl AuthAttempt {
    fn load_transaction(&self) -> Result<Option<AuthTransaction>> {
        let sql = self.state.storage().sql();
        let rows: Vec<StoredRow> = sql
            .exec("SELECT record FROM auth_transaction WHERE id = 1", None)?
            .to_array()?;
        match rows.into_iter().next() {
            Some(row) => Ok(Some(
                serde_json::from_str(&row.record)
                    .map_err(|error| worker::Error::RustError(error.to_string()))?,
            )),
            None => Ok(None),
        }
    }

    fn save_transaction(&self, transaction: &AuthTransaction) -> Result<()> {
        let record = serde_json::to_string(transaction)
            .map_err(|error| worker::Error::RustError(error.to_string()))?;
        self.state.storage().sql().exec(
            "INSERT INTO auth_transaction (id, record) VALUES (1, ?) ON CONFLICT(id) DO UPDATE SET record = excluded.record",
            vec![SqlStorageValue::String(record)],
        )?;
        Ok(())
    }

    fn delete_transaction(&self) -> Result<()> {
        self.state
            .storage()
            .sql()
            .exec("DELETE FROM auth_transaction WHERE id = 1", None)?;
        Ok(())
    }

    async fn handle_internal_start(&self, req: Request) -> Result<Response> {
        let mut req = req;
        let body: InternalStart = match parse_json_body(&mut req).await {
            Ok(body) => body,
            Err(error) => return error_response(error),
        };
        if let Err(error) = validate_start_inputs(&body.challenge) {
            return error_response(error);
        }
        if body.created_at >= body.expires_at {
            return error_response(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Invalid expiration",
            ));
        }
        let transaction = AuthTransaction {
            attempt_id: body.attempt_id,
            challenge: body.challenge,
            build_profile: body.build_profile,
            status: AttemptStatus::Created,
            created_at: body.created_at,
            expires_at: body.expires_at,
            launch_hash: body.launch_hash,
            browser_session_hash: None,
            oauth_state_hash: None,
            handoff_hash: None,
            authorization_code: None,
        };
        let storage = self.state.storage();
        let result = storage.transaction_sync(|| {
            if self.load_transaction()?.is_some() {
                return Ok(Err(ProtocolError::new(
                    ErrorCode::InvalidRequest,
                    "Authentication attempt already exists",
                )));
            }
            self.save_transaction(&transaction)?;
            Ok(Ok(()))
        })?;
        if let Err(error) = result {
            return error_response(error);
        }
        storage
            .set_alarm(Duration::from_secs(
                body.expires_at.saturating_sub(body.created_at),
            ))
            .await?;
        json_response(&InternalAck {}, 200)
    }

    async fn handle_internal_authorize(&self, mut req: Request) -> Result<Response> {
        let body: InternalAuthorize = match parse_json_body(&mut req).await {
            Ok(body) => body,
            Err(error) => return error_response(error),
        };
        let storage = self.state.storage();
        let result = storage.transaction_sync(|| {
            let Some(mut transaction) = self.load_transaction()? else {
                return Ok(Err(ProtocolError::new(
                    ErrorCode::AttemptNotFound,
                    "Authentication attempt not found",
                )));
            };
            if let Err(error) = transaction.authorize(
                &body.launch_token,
                &body.session_token,
                &body.oauth_state,
                body.now,
            ) {
                return Ok(Err(error));
            }
            self.save_transaction(&transaction)?;
            Ok(Ok(InternalAuthorizeResponse {
                expires_at: transaction.expires_at,
            }))
        })?;
        match result {
            Ok(response) => json_response(&response, 200),
            Err(error) => error_response(error),
        }
    }

    async fn handle_internal_callback(&self, mut req: Request) -> Result<Response> {
        let body: InternalCallback = match parse_json_body(&mut req).await {
            Ok(body) => body,
            Err(error) => return error_response(error),
        };
        let storage = self.state.storage();
        let result = storage.transaction_sync(|| {
            let Some(mut transaction) = self.load_transaction()? else {
                return Ok(Err(ProtocolError::new(
                    ErrorCode::AttemptNotFound,
                    "Authentication attempt not found",
                )));
            };
            let outcome = match transaction.handle_callback(
                &body.oauth_state,
                &body.session_token,
                body.code.as_deref(),
                body.denied,
                &body.handoff_token,
                body.now,
            ) {
                Ok(outcome) => outcome,
                Err(error) => return Ok(Err(error)),
            };
            self.save_transaction(&transaction)?;
            Ok(Ok(InternalCallbackResponse {
                build_profile: transaction.build_profile,
                denied: outcome == CallbackOutcome::Denied,
            }))
        })?;
        match result {
            Ok(response) => json_response(&response, 200),
            Err(error) => error_response(error),
        }
    }

    async fn handle_internal_claim(&self, mut req: Request) -> Result<Response> {
        let body: InternalClaim = match parse_json_body(&mut req).await {
            Ok(body) => body,
            Err(error) => return error_response(error),
        };
        let storage = self.state.storage();
        let result = storage.transaction_sync(|| {
            let Some(mut transaction) = self.load_transaction()? else {
                return Ok(Err(ProtocolError::new(
                    ErrorCode::AttemptNotFound,
                    "Authentication attempt not found",
                )));
            };
            match transaction.claim_redemption(&body.handoff_token, &body.verifier, body.now) {
                Ok(RedeemClaim::Authorized { code }) => {
                    transaction.authorization_code = None;
                    self.save_transaction(&transaction)?;
                    Ok(Ok(InternalClaimResponse {
                        outcome: "authorized".to_string(),
                        code: Some(code),
                    }))
                }
                Ok(RedeemClaim::Denied) => {
                    self.delete_transaction()?;
                    Ok(Ok(InternalClaimResponse {
                        outcome: "denied".to_string(),
                        code: None,
                    }))
                }
                Err(error) => Ok(Err(error)),
            }
        })?;
        match result {
            Ok(response) => json_response(&response, 200),
            Err(error) => error_response(error),
        }
    }

    async fn handle_internal_complete(&self) -> Result<Response> {
        let storage = self.state.storage();
        storage.transaction_sync(|| {
            self.delete_transaction()?;
            Ok(())
        })?;
        let _ = storage.delete_alarm().await;
        finish_response(Response::empty()?)
    }
}

impl DurableObject for AuthAttempt {
    fn new(state: State, _env: Env) -> Self {
        state
            .storage()
            .sql()
            .exec(
                "CREATE TABLE IF NOT EXISTS auth_transaction (id INTEGER PRIMARY KEY CHECK (id = 1), record TEXT NOT NULL)",
                None,
            )
            .expect("create auth_transaction table");
        Self { state }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        match req.path().as_str() {
            "/internal/start" => self.handle_internal_start(req).await,
            "/internal/authorize" => self.handle_internal_authorize(req).await,
            "/internal/callback" => self.handle_internal_callback(req).await,
            "/internal/redeem/claim" => self.handle_internal_claim(req).await,
            "/internal/redeem/complete" => self.handle_internal_complete().await,
            _ => finish_response(Response::error("Not Found", 404)?),
        }
    }

    async fn alarm(&self) -> Result<Response> {
        let now = worker_now_seconds();
        let storage = self.state.storage();
        let remaining = storage.transaction_sync(|| {
            if let Some(transaction) = self.load_transaction()? {
                if transaction.is_expired(now) {
                    self.delete_transaction()?;
                    Ok(None)
                } else {
                    Ok(Some(transaction.expires_at.saturating_sub(now)))
                }
            } else {
                Ok(None)
            }
        })?;
        if let Some(seconds) = remaining {
            if seconds > 0 {
                storage.set_alarm(Duration::from_secs(seconds)).await?;
            }
        }
        finish_response(Response::empty()?)
    }
}

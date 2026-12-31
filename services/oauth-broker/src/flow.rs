use auth_protocol::{BuildProfile, ErrorCode, ProtocolError, RedeemAuthResponse, UserInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ATTEMPT_TTL_SECONDS: u64 = 600;
pub const INSTAPAPER_AUTHORIZE_URL: &str = "https://www.instapaper.com/oauth2/authorize";
pub const INSTAPAPER_TOKEN_URL: &str = "https://www.instapaper.com/oauth2/token";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Created,
    AwaitingCallback,
    AwaitingRedemption,
    Denied,
    Redeeming,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTransaction {
    pub attempt_id: String,
    pub challenge: String,
    pub build_profile: BuildProfile,
    pub status: AttemptStatus,
    pub created_at: u64,
    pub expires_at: u64,
    pub launch_hash: String,
    pub browser_session_hash: Option<String>,
    pub oauth_state_hash: Option<String>,
    pub handoff_hash: Option<String>,
    pub authorization_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackOutcome {
    Authorized,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedeemClaim {
    Authorized { code: String },
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstapaperTokenResponse {
    pub token_type: String,
    pub access_token: String,
    pub user: UserInfo,
}

pub fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    hex::encode(digest)
}

pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut difference = left.len() ^ right.len();
    let max_len = left.len().max(right.len());
    for index in 0..max_len {
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        difference |= (left_byte ^ right_byte) as usize;
    }
    difference == 0
}

pub fn is_valid_challenge(challenge: &str) -> bool {
    challenge.len() == 64 && challenge.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn is_valid_token(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_whitespace)
}

pub fn validate_start_inputs(challenge: &str) -> Result<(), ProtocolError> {
    if !is_valid_challenge(challenge) {
        return Err(ProtocolError::new(
            ErrorCode::InvalidChallenge,
            "Challenge must be a hex-encoded SHA-256 digest",
        ));
    }
    Ok(())
}

pub fn validate_redeem_inputs(
    attempt_id: &str,
    handoff: &str,
    verifier: &str,
) -> Result<(), ProtocolError> {
    if !is_valid_token(attempt_id) || !is_valid_token(handoff) || !is_valid_token(verifier) {
        return Err(ProtocolError::new(
            ErrorCode::InvalidRequest,
            "Invalid redemption request",
        ));
    }
    Ok(())
}

impl AuthTransaction {
    pub fn new(
        attempt_id: String,
        challenge: String,
        build_profile: BuildProfile,
        created_at: u64,
        expires_at: u64,
        launch_token: &str,
    ) -> Result<Self, ProtocolError> {
        validate_start_inputs(&challenge)?;
        Ok(Self {
            attempt_id,
            challenge,
            build_profile,
            status: AttemptStatus::Created,
            created_at,
            expires_at,
            launch_hash: sha256_hex(launch_token),
            browser_session_hash: None,
            oauth_state_hash: None,
            handoff_hash: None,
            authorization_code: None,
        })
    }

    fn ensure_active(&self, now: u64) -> Result<(), ProtocolError> {
        if self.status == AttemptStatus::Failed {
            return Err(ProtocolError::new(
                ErrorCode::ExchangeFailed,
                "Authentication attempt failed",
            ));
        }
        if now >= self.expires_at {
            return Err(ProtocolError::new(
                ErrorCode::AttemptExpired,
                "Authentication attempt has expired",
            ));
        }
        Ok(())
    }

    pub fn authorize(
        &mut self,
        launch_token: &str,
        session_token: &str,
        oauth_state: &str,
        now: u64,
    ) -> Result<(), ProtocolError> {
        self.ensure_active(now)?;
        if self.status != AttemptStatus::Created {
            return Err(ProtocolError::new(
                ErrorCode::InvalidLaunch,
                "Browser launch has already been used",
            ));
        }
        if !constant_time_eq(&sha256_hex(launch_token), &self.launch_hash) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidLaunch,
                "Invalid browser launch",
            ));
        }
        if session_token.is_empty() || oauth_state.is_empty() {
            return Err(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Missing browser binding",
            ));
        }
        self.status = AttemptStatus::AwaitingCallback;
        self.launch_hash.clear();
        self.browser_session_hash = Some(sha256_hex(session_token));
        self.oauth_state_hash = Some(sha256_hex(oauth_state));
        Ok(())
    }

    pub fn handle_callback(
        &mut self,
        oauth_state: &str,
        session_token: &str,
        code: Option<&str>,
        denied: bool,
        handoff_token: &str,
        now: u64,
    ) -> Result<CallbackOutcome, ProtocolError> {
        self.ensure_active(now)?;
        if self.status != AttemptStatus::AwaitingCallback {
            return Err(ProtocolError::new(
                ErrorCode::AttemptConsumed,
                "Authentication attempt is no longer awaiting the callback",
            ));
        }
        let expected_state = self.oauth_state_hash.as_deref().ok_or_else(|| {
            ProtocolError::new(ErrorCode::InvalidOAuthState, "OAuth state is not bound")
        })?;
        if !constant_time_eq(&sha256_hex(oauth_state), expected_state) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidOAuthState,
                "OAuth state mismatch",
            ));
        }
        let expected_session = self.browser_session_hash.as_deref().ok_or_else(|| {
            ProtocolError::new(
                ErrorCode::BrowserSessionMismatch,
                "Browser session is not bound",
            )
        })?;
        if !constant_time_eq(&sha256_hex(session_token), expected_session) {
            return Err(ProtocolError::new(
                ErrorCode::BrowserSessionMismatch,
                "Browser session mismatch",
            ));
        }
        if !is_valid_token(handoff_token) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Invalid handoff token",
            ));
        }
        if !denied && !code.is_some_and(is_valid_token) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidRequest,
                "Missing authorization code",
            ));
        }
        self.oauth_state_hash = None;
        self.browser_session_hash = None;
        self.handoff_hash = Some(sha256_hex(handoff_token));
        if denied {
            self.status = AttemptStatus::Denied;
            self.authorization_code = None;
            Ok(CallbackOutcome::Denied)
        } else {
            self.authorization_code = code.map(str::to_string);
            self.status = AttemptStatus::AwaitingRedemption;
            Ok(CallbackOutcome::Authorized)
        }
    }

    fn verify_redemption(&self, handoff_token: &str, verifier: &str) -> Result<(), ProtocolError> {
        let expected_handoff = self
            .handoff_hash
            .as_deref()
            .ok_or_else(|| ProtocolError::new(ErrorCode::InvalidHandoff, "Handoff is not bound"))?;
        if !constant_time_eq(&sha256_hex(handoff_token), expected_handoff) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidHandoff,
                "Invalid handoff",
            ));
        }
        if !constant_time_eq(&sha256_hex(verifier), &self.challenge) {
            return Err(ProtocolError::new(
                ErrorCode::InvalidVerifier,
                "Verifier does not match the original challenge",
            ));
        }
        Ok(())
    }

    pub fn claim_redemption(
        &mut self,
        handoff_token: &str,
        verifier: &str,
        now: u64,
    ) -> Result<RedeemClaim, ProtocolError> {
        self.ensure_active(now)?;
        match self.status {
            AttemptStatus::AwaitingRedemption => {
                self.verify_redemption(handoff_token, verifier)?;
                let code = self.authorization_code.clone().ok_or_else(|| {
                    ProtocolError::new(ErrorCode::InvalidRequest, "Missing authorization code")
                })?;
                self.status = AttemptStatus::Redeeming;
                self.handoff_hash = None;
                Ok(RedeemClaim::Authorized { code })
            }
            AttemptStatus::Denied => {
                self.verify_redemption(handoff_token, verifier)?;
                self.status = AttemptStatus::Failed;
                self.handoff_hash = None;
                Ok(RedeemClaim::Denied)
            }
            AttemptStatus::Redeeming => Err(ProtocolError::new(
                ErrorCode::ExchangeInProgress,
                "Authentication exchange is already in progress",
            )),
            AttemptStatus::Failed => Err(ProtocolError::new(
                ErrorCode::ExchangeFailed,
                "Authentication attempt already failed",
            )),
            AttemptStatus::Created | AttemptStatus::AwaitingCallback => Err(ProtocolError::new(
                ErrorCode::InvalidHandoff,
                "Authentication attempt has no handoff",
            )),
        }
    }

    pub fn fail_exchange(&mut self) {
        self.status = AttemptStatus::Failed;
        self.authorization_code = None;
        self.handoff_hash = None;
        self.browser_session_hash = None;
        self.oauth_state_hash = None;
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

pub fn build_instapaper_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
) -> Result<String, ProtocolError> {
    if client_id.is_empty() || redirect_uri.is_empty() || state.is_empty() {
        return Err(ProtocolError::new(
            ErrorCode::InternalError,
            "Broker configuration is incomplete",
        ));
    }
    let mut url = url::Url::parse(INSTAPAPER_AUTHORIZE_URL)
        .map_err(|_| ProtocolError::new(ErrorCode::InternalError, "Invalid authorization URL"))?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("state", state);
    Ok(url.into())
}

pub fn build_token_request_body(
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", client_id)
        .append_pair("client_secret", client_secret)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code", code)
        .finish()
}

pub fn build_desktop_redirect_url(
    build_profile: BuildProfile,
    handoff_token: &str,
) -> Result<String, ProtocolError> {
    if !is_valid_token(handoff_token) {
        return Err(ProtocolError::new(
            ErrorCode::InternalError,
            "Invalid handoff token",
        ));
    }
    let mut url = url::Url::parse(build_profile.redirect_uri())
        .map_err(|_| ProtocolError::new(ErrorCode::InternalError, "Invalid redirect URI"))?;
    url.query_pairs_mut().append_pair("handoff", handoff_token);
    Ok(url.into())
}

#[derive(Debug, Deserialize)]
struct TokenEndpointSuccess {
    token_type: String,
    access_token: String,
    user: UserInfo,
}

#[derive(Debug, Deserialize)]
struct TokenEndpointError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

pub fn parse_token_response(status: u16, body: &str) -> Result<RedeemAuthResponse, ProtocolError> {
    if status != 200 {
        let message = serde_json::from_str::<TokenEndpointError>(body)
            .map(|error| {
                if let Some(description) = error.error_description {
                    format!(
                        "Instapaper rejected the token exchange: {} ({})",
                        error.error, description
                    )
                } else {
                    format!("Instapaper rejected the token exchange: {}", error.error)
                }
            })
            .unwrap_or_else(|_| "Instapaper rejected the token exchange".to_string());
        return Err(ProtocolError::new(ErrorCode::ExchangeFailed, message));
    }
    let parsed: TokenEndpointSuccess = serde_json::from_str(body).map_err(|_| {
        ProtocolError::new(
            ErrorCode::ExchangeFailed,
            "Instapaper returned a malformed token response",
        )
    })?;
    if !parsed.token_type.eq_ignore_ascii_case("bearer")
        || parsed.access_token.is_empty()
        || parsed.user.username.is_empty()
    {
        return Err(ProtocolError::new(
            ErrorCode::ExchangeFailed,
            "Instapaper returned an invalid token response",
        ));
    }
    Ok(RedeemAuthResponse {
        token_type: parsed.token_type,
        access_token: parsed.access_token,
        user: parsed.user,
    })
}

pub fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

pub fn build_handoff_page(desktop_uri: &str, denied: bool) -> String {
    let escaped = html_escape(desktop_uri);
    let title = if denied {
        "Sign-in cancelled"
    } else {
        "Return to Cauldron"
    };
    let message = if denied {
        "Sign-in was cancelled. You can return to Cauldron to finish."
    } else {
        "Sign-in is complete. Cauldron should open automatically."
    };
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\">\n<title>{title}</title>\n<meta http-equiv=\"refresh\" content=\"0;url={escaped}\">\n</head>\n<body>\n<h1>{title}</h1>\n<p>{message}</p>\n<p><a href=\"{escaped}\">Open Cauldron</a></p>\n<script>window.location.replace({uri_json});</script>\n</body>\n</html>\n",
        title = title,
        message = message,
        escaped = escaped,
        uri_json = serde_json::to_string(desktop_uri).unwrap_or_else(|_| "\"\"".to_string()),
    )
}

pub fn build_error_page(message: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta name=\"referrer\" content=\"no-referrer\">\n<title>Sign-in failed</title>\n</head>\n<body>\n<h1>Sign-in failed</h1>\n<p>{}</p>\n</body>\n</html>\n",
        html_escape(message)
    )
}

pub fn protocol_error_status(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::InvalidRequest
        | ErrorCode::UnsupportedProtocolVersion
        | ErrorCode::InvalidChallenge
        | ErrorCode::InvalidLaunch => 400,
        ErrorCode::AttemptNotFound
        | ErrorCode::AttemptExpired
        | ErrorCode::AttemptCancelled
        | ErrorCode::InvalidOAuthState
        | ErrorCode::BrowserSessionMismatch
        | ErrorCode::InvalidHandoff
        | ErrorCode::InvalidVerifier
        | ErrorCode::AuthorizationDenied
        | ErrorCode::AttemptConsumed => 400,
        ErrorCode::ExchangeInProgress => 409,
        ErrorCode::ExchangeFailed => 502,
        ErrorCode::RateLimited => 429,
        ErrorCode::InternalError => 500,
    }
}

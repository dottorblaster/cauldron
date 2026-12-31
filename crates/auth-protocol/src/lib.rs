use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

pub const START_PATH: &str = "/v1/auth/start";
pub const AUTHORIZE_PATH: &str = "/v1/auth/authorize";
pub const CALLBACK_PATH: &str = "/oauth/callback";
pub const REDEEM_PATH: &str = "/v1/auth/redeem";
pub const HEALTH_PATH: &str = "/healthz";

pub const STABLE_REDIRECT_URI: &str = "it.dottorblaster.cauldron://oauth/complete";
pub const DEVELOPMENT_REDIRECT_URI: &str = "it.dottorblaster.cauldron.devel://oauth/complete";

pub const fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildProfile {
    Stable,
    Development,
}

impl BuildProfile {
    pub const fn redirect_uri(self) -> &'static str {
        match self {
            Self::Stable => STABLE_REDIRECT_URI,
            Self::Development => DEVELOPMENT_REDIRECT_URI,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAuthRequest {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    pub challenge: String,
    pub build_profile: BuildProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAuthResponse {
    pub attempt_id: String,
    pub launch_url: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemAuthRequest {
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    pub attempt_id: String,
    pub handoff: String,
    pub verifier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInfo {
    pub id: i64,
    pub username: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemAuthResponse {
    pub token_type: String,
    pub access_token: String,
    pub user: UserInfo,
}

impl std::fmt::Debug for RedeemAuthResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedeemAuthResponse")
            .field("token_type", &self.token_type)
            .field("access_token", &"[REDACTED]")
            .field("user", &self.user)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedProtocolVersion,
    InvalidChallenge,
    AttemptNotFound,
    AttemptExpired,
    AttemptCancelled,
    AttemptConsumed,
    InvalidLaunch,
    #[serde(rename = "invalid_oauth_state")]
    InvalidOAuthState,
    BrowserSessionMismatch,
    InvalidHandoff,
    InvalidVerifier,
    AuthorizationDenied,
    ExchangeInProgress,
    ExchangeFailed,
    RateLimited,
    InternalError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: ErrorCode,
    pub message: String,
}

impl ProtocolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ProtocolError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: ProtocolError,
}

impl ErrorResponse {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ProtocolError::new(code, message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
}

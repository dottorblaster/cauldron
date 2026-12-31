use auth_protocol::*;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/v1/{}",
        env!("CARGO_MANIFEST_DIR"),
        name
    ))
    .unwrap()
}

#[test]
fn v1_start_request_roundtrips() {
    let json = fixture("start_request.json");
    let request: StartAuthRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(request.protocol_version, PROTOCOL_VERSION);
    assert_eq!(request.build_profile, BuildProfile::Stable);
    assert_eq!(serde_json::to_string(&request).unwrap().len() > 0, true);
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn v1_start_response_roundtrips() {
    let json = fixture("start_response.json");
    let response: StartAuthResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(response.attempt_id, "0123456789abcdef0123456789abcdef");
    assert!(response.launch_url.contains("/v1/auth/authorize"));
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn v1_redeem_request_roundtrips() {
    let json = fixture("redeem_request.json");
    let request: RedeemAuthRequest = serde_json::from_str(&json).unwrap();
    assert_eq!(request.protocol_version, PROTOCOL_VERSION);
    assert_eq!(request.attempt_id, "0123456789abcdef0123456789abcdef");
    assert_eq!(request.handoff, "handoff-token");
    assert_eq!(request.verifier, "verifier-token");
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&request).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn v1_redeem_response_roundtrips() {
    let json = fixture("redeem_response.json");
    let response: RedeemAuthResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(response.access_token, "access-token");
    assert_eq!(response.token_type, "Bearer");
    assert_eq!(response.user.id, 42);
    assert_eq!(response.user.username, "reader@example.com");
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn v1_error_response_roundtrips() {
    let json = fixture("error_response.json");
    let response: ErrorResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(response.error.code, ErrorCode::AuthorizationDenied);
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn v1_health_response_roundtrips() {
    let json = fixture("health_response.json");
    let response: HealthResponse = serde_json::from_str(&json).unwrap();
    assert_eq!(response.status, "ok");
    let value: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&response).unwrap()).unwrap();
    let original: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value, original);
}

#[test]
fn requests_default_to_current_protocol_version() {
    let request: StartAuthRequest =
        serde_json::from_str(r#"{"challenge":"abc","build_profile":"development"}"#).unwrap();
    assert_eq!(request.protocol_version, PROTOCOL_VERSION);

    let redeem: RedeemAuthRequest =
        serde_json::from_str(r#"{"attempt_id":"a","handoff":"h","verifier":"v"}"#).unwrap();
    assert_eq!(redeem.protocol_version, PROTOCOL_VERSION);
}

#[test]
fn redirect_destinations_are_fixed_per_profile() {
    assert_eq!(
        BuildProfile::Stable.redirect_uri(),
        "it.dottorblaster.cauldron://oauth/complete"
    );
    assert_eq!(
        BuildProfile::Development.redirect_uri(),
        "it.dottorblaster.cauldron.devel://oauth/complete"
    );
    assert_ne!(
        BuildProfile::Stable.redirect_uri(),
        BuildProfile::Development.redirect_uri()
    );
}

#[test]
fn protocol_error_codes_serialize_stably() {
    let cases = [
        (ErrorCode::InvalidRequest, "\"invalid_request\""),
        (
            ErrorCode::UnsupportedProtocolVersion,
            "\"unsupported_protocol_version\"",
        ),
        (ErrorCode::InvalidChallenge, "\"invalid_challenge\""),
        (ErrorCode::AttemptNotFound, "\"attempt_not_found\""),
        (ErrorCode::AttemptExpired, "\"attempt_expired\""),
        (ErrorCode::AttemptCancelled, "\"attempt_cancelled\""),
        (ErrorCode::AttemptConsumed, "\"attempt_consumed\""),
        (ErrorCode::InvalidLaunch, "\"invalid_launch\""),
        (ErrorCode::InvalidOAuthState, "\"invalid_oauth_state\""),
        (
            ErrorCode::BrowserSessionMismatch,
            "\"browser_session_mismatch\"",
        ),
        (ErrorCode::InvalidHandoff, "\"invalid_handoff\""),
        (ErrorCode::InvalidVerifier, "\"invalid_verifier\""),
        (ErrorCode::AuthorizationDenied, "\"authorization_denied\""),
        (ErrorCode::ExchangeInProgress, "\"exchange_in_progress\""),
        (ErrorCode::ExchangeFailed, "\"exchange_failed\""),
        (ErrorCode::RateLimited, "\"rate_limited\""),
        (ErrorCode::InternalError, "\"internal_error\""),
    ];
    for (code, expected) in cases {
        assert_eq!(serde_json::to_string(&code).unwrap(), expected);
    }
}

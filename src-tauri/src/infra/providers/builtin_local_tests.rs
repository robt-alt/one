use super::*;

#[test]
fn retryable_sidecar_503_classifier_works() {
    assert!(is_retryable_sidecar_http(
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        r#"{"error":{"code":503,"message":"server is shutting down","type":"unavailable_error"}}"#
    ));
    assert!(is_retryable_sidecar_http(
        reqwest::StatusCode::SERVICE_UNAVAILABLE,
        r#"{"error":{"code":503,"message":"Loading model"}}"#
    ));
    assert!(!is_retryable_sidecar_http(
        reqwest::StatusCode::BAD_REQUEST,
        r#"{"error":{"code":400,"message":"invalid request"}}"#
    ));
}

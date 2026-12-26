use super::*;

#[test]
fn rfc6455_official_accept_key_vector_matches() {
    assert_eq!(
        compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn masked_client_frame_roundtrips_cleanly() {
    let payload = br#"{"type":"heartbeat","active_jobs":2}"#;
    let mut encoded = encode_masked_frame(0x1, payload);
    let decoded = try_decode_frame(&mut encoded).expect("frame must decode");
    assert_eq!(decoded.opcode, 0x1);
    assert_eq!(decoded.payload, payload);
    assert!(encoded.is_empty());
}

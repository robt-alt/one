use super::*;

#[test]
fn encodes_short_and_long_pairing_urls_into_valid_svg() {
    let short = encode_qr_svg_data_url("https://one.example.com/#pair=ABCD-EFGH")
        .expect("short url must encode");
    assert!(short.starts_with("data:image/svg+xml;base64,"));

    let long_url = "https://solid-instant-stations-resumes.trycloudflare.com/#server=https%3A%2F%2Fsolid-instant-stations-resumes.trycloudflare.com&pair=A7K9-M2QX";
    let mat = encode_qr_matrix(long_url.as_bytes()).expect("long tunnel url must encode");
    assert!(mat.len() >= 45); // Version 7+ exercises version-info bits cleanly
}

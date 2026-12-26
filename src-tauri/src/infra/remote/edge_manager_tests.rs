use super::*;

#[test]
fn parses_all_beginner_invite_formats() {
    let f1 = JoinHubClusterInput {
        invite: "one://join?hub=https%3A%2F%2Fdemo.trycloudflare.com&code=AW6P-PDFH".into(),
        hub_url: String::new(),
        pairing_code: String::new(),
        node_name: String::new(),
    };
    assert_eq!(
        parse_cluster_invite(&f1).unwrap(),
        ("https://demo.trycloudflare.com".into(), "AW6P-PDFH".into())
    );

    let f2 = JoinHubClusterInput {
        invite: "https://demo.trycloudflare.com/#pair=9K2M-ABCD".into(),
        hub_url: String::new(),
        pairing_code: String::new(),
        node_name: String::new(),
    };
    assert_eq!(
        parse_cluster_invite(&f2).unwrap(),
        ("https://demo.trycloudflare.com".into(), "9K2M-ABCD".into())
    );

    let f3 = JoinHubClusterInput {
        invite: "one-daemon --join https://demo.trycloudflare.com --code XY12-ZZ88".into(),
        hub_url: String::new(),
        pairing_code: String::new(),
        node_name: String::new(),
    };
    assert_eq!(
        parse_cluster_invite(&f3).unwrap(),
        ("https://demo.trycloudflare.com".into(), "XY12-ZZ88".into())
    );

    let bad = JoinHubClusterInput {
        invite: "random-garbage".into(),
        hub_url: String::new(),
        pairing_code: String::new(),
        node_name: String::new(),
    };
    assert!(parse_cluster_invite(&bad).is_err());
}

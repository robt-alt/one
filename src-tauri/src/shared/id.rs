use uuid::Uuid;

/// Generate a prefixed short unique identifier matching the legacy `{prefix}_{10_hex}` format.
pub fn uid(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{}_{}", prefix, &hex[..10])
}

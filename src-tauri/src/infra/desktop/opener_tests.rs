use super::*;
use tempfile::tempdir;

#[test]
fn read_local_file_preview_embeds_base64_data_url_for_local_images() {
    let dir = tempdir().unwrap();
    let img_path = dir.path().join("board-1.1.png");
    // Minimal valid 1x1 PNG header bytes
    let png_bytes: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52,
    ];
    std::fs::write(&img_path, png_bytes).unwrap();

    let href = format!("file://{}", img_path.display());
    let preview = read_local_file_preview(&href, None).unwrap();
    assert_eq!(preview.kind, "image");
    assert_eq!(preview.file_name, "board-1.1.png");
    assert!(
        preview.image_data_url.starts_with("data:image/png;base64,"),
        "expected PNG data URL, got: {}",
        preview.image_data_url
    );
}

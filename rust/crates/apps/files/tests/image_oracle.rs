//! `image::gd_dimensions()` against PHP's GD: `oracle/images.json`, made by
//! `oracle/images.php`, has what `imagecreatefromstring()` makes of generated
//! PNG files. Rust may leave any file to PHP, but the dimensions it gives
//! must be GD's, and the well formed files must be measured.

use base64::Engine as _;
use phab_app_files::image::gd_dimensions;
use serde_json::Value;

#[test]
fn rust_measures_what_gd_measures() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("oracle/images.json")).expect("images.json");
    let mut measured = 0;
    for case in &cases {
        let name = case["name"].as_str().expect("name");
        let data = base64::engine::general_purpose::STANDARD
            .decode(case["data"].as_str().expect("data"))
            .expect("base64");
        let rust = gd_dimensions(&data);
        let gd = &case["gd"];
        if let Some((width, height)) = rust {
            measured += 1;
            assert_eq!(
                gd,
                &serde_json::json!([width, height]),
                "{name}: Rust measures what GD doesn't"
            );
        }
        if name.starts_with("type ")
            || name.starts_with("filter ")
            || name.starts_with("jpeg ")
                && !name.ends_with("progressive")
                && is_size(name.split(' ').nth(1).unwrap_or(""))
            || name.starts_with("gif") && is_size(name.split(' ').nth(1).unwrap_or(""))
            || name.starts_with("large 1000x")
        {
            assert!(rust.is_some(), "{name}: well formed, but left to PHP");
        }
    }
    // Every file GD decodes but those Rust leaves to PHP: PNG files with
    // broken ancillary chunks, extra data, palettes out of place or too
    // large, GIF files whose first image doesn't cover the screen, without
    // colors or pixels, or with stray bytes, progressive, arithmetic, CMYK
    // and odd JPEG files, and images too large.
    assert_eq!(measured, 146, "files measured");
}

/// Whether a word is a size, like `10x7`.
fn is_size(word: &str) -> bool {
    word.split_once('x').is_some_and(|(width, height)| {
        [width, height]
            .iter()
            .all(|side| !side.is_empty() && side.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

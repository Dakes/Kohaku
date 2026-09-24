//! The screenshot pipeline on arbitrary bytes: never panics, and anything it accepts
//! comes out as a WebP of at most 2560 pixels a side.
#![no_main]

use kohaku::screenshots::{STORED_SIDE, check, reencode};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(checked) = check(data) else {
        return;
    };
    let header = checked.header;
    let Ok(encoded) = reencode(&checked) else {
        return;
    };
    assert!(encoded.width.max(encoded.height) <= STORED_SIDE);
    assert!(encoded.width <= header.width && encoded.height <= header.height);
    assert_eq!(&encoded.webp[..4], b"RIFF");
    assert_eq!(&encoded.webp[8..12], b"WEBP");
});

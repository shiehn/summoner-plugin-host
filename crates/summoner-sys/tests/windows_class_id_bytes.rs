#![cfg(windows)]

// Compile this test directly with rustc --test to exercise the Rust boundary
// without building the VST3 shim, linking the SDK, or opening a plugin.
#[path = "../src/vst3/class_id.rs"]
mod class_id;

// Canonical hex 00112233445566778899aabbccddeeff, with distinct bytes in every
// field. Generate the SDK input from the GUID fields, independent of the helper.
const CANONICAL: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

fn sdk_bytes() -> [u8; 16] {
    let mut native = [0; 16];
    native[..4].copy_from_slice(&0x0011_2233_u32.to_le_bytes());
    native[4..6].copy_from_slice(&0x4455_u16.to_le_bytes());
    native[6..8].copy_from_slice(&0x6677_u16.to_le_bytes());
    native[8..].copy_from_slice(&[0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
    native
}

#[test]
fn factory_bytes_match_the_canonical_descriptor() {
    assert_eq!(class_id::from_sdk(sdk_bytes()), CANONICAL);
}

#[test]
fn create_input_has_the_exact_sdk_field_order() {
    assert_eq!(class_id::to_sdk(&CANONICAL), sdk_bytes());
}

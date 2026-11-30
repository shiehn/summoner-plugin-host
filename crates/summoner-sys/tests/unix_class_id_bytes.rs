#![cfg(unix)]

// Compile this test directly with rustc --test to exercise the Rust boundary
// without building the VST3 shim, linking the SDK, or opening a plugin.
#[path = "../src/vst3/class_id.rs"]
mod class_id;

// Canonical hex 00112233445566778899aabbccddeeff, with distinct bytes in every
// field. On Unix the SDK uses these bytes as they are.
const CANONICAL: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

// The COM GUID layout of the same ID, generated from its typed little-endian
// fields. Unix must not produce or consume this order.
fn com_bytes() -> [u8; 16] {
    let mut com = [0; 16];
    com[..4].copy_from_slice(&0x0011_2233_u32.to_le_bytes());
    com[4..6].copy_from_slice(&0x4455_u16.to_le_bytes());
    com[6..8].copy_from_slice(&0x6677_u16.to_le_bytes());
    com[8..].copy_from_slice(&[0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
    com
}

#[test]
fn the_vectors_differ_in_every_swapped_field() {
    let com = com_bytes();
    for field in [0..4, 4..6, 6..8] {
        assert_ne!(CANONICAL[field.clone()], com[field]);
    }
    assert_eq!(CANONICAL[8..], com[8..]);
}

#[test]
fn factory_bytes_are_the_canonical_descriptor_unchanged() {
    assert_eq!(class_id::from_sdk(CANONICAL), CANONICAL);
    assert_eq!(class_id::from_sdk(com_bytes()), com_bytes());
}

#[test]
fn create_input_is_the_canonical_id_unchanged() {
    assert_eq!(class_id::to_sdk(&CANONICAL), CANONICAL);
    assert_eq!(class_id::to_sdk(&com_bytes()), com_bytes());
}

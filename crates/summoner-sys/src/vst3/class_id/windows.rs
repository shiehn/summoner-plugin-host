// COM stores Data1, Data2 and Data3 in little-endian order, with the tail unchanged.
// Reversing the three fields converts in either direction.
fn swap_fields(mut cid: [u8; 16]) -> [u8; 16] {
    cid[0..4].reverse();
    cid[4..6].reverse();
    cid[6..8].reverse();
    cid
}

pub(super) fn from_sdk(cid: [u8; 16]) -> [u8; 16] {
    swap_fields(cid)
}

pub(super) fn to_sdk(cid: &[u8; 16]) -> [u8; 16] {
    swap_fields(*cid)
}

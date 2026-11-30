pub(super) fn from_sdk(cid: [u8; 16]) -> [u8; 16] {
    cid
}

pub(super) fn to_sdk(cid: &[u8; 16]) -> [u8; 16] {
    *cid
}

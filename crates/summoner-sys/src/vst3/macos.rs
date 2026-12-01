use super::Error;

pub(super) fn other_status(_status: i32) -> Error {
    Error::Failed(String::new())
}

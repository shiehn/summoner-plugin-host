//! Private control I/O for the host entry and its reader and scan mode: on unix a socket whose descriptors ride on
//! the bytes, on Windows the floor's named pipe whose records carry handles.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::{
    Object, Rx, Tx, receive, shutdown, split, take_child_end, wait_for_eof, write,
};
#[cfg(windows)]
pub(crate) use windows::{
    Object, Rx, Tx, receive, shutdown, split, take_child_end, wait_for_eof, write,
};

pub(crate) enum Receive {
    Data(usize),
    PeerClosed,
    Refused,
}

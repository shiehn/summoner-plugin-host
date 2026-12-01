//! Private control I/O for the Unix host entry and its reader and scan mode.
mod unix;

pub(crate) use unix::{
    Object, Rx, Tx, receive, shutdown, split, take_child_end, wait_for_eof, write,
};

pub(crate) enum Receive {
    Data(usize),
    PeerClosed,
    Refused,
}

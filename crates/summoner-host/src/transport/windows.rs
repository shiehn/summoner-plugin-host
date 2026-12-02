//! Windows: the control channel is the floor's named pipe (`runecraft_ipc::channel`). Its name is this process's
//! first argument, so nothing is inherited; the parent checked this process (pid, job, token) before sending a byte,
//! and the objects a record carries are handles the parent duplicated into this process with their own rights,
//! owned here on arrival.
use std::io;
use std::time::{Duration, Instant};

use runecraft_ipc::channel::windows::ChildEndExt;
use runecraft_ipc::channel::{ChanRx, ChanTx, ChildEnd, RecvStatus, Transferable};

use super::Receive;

pub(crate) type Tx = ChanTx;
pub(crate) type Rx = ChanRx;
pub(crate) type Object = Transferable;

/// The longest a write may stall before it fails (the channel is then poisoned and the write's caller sees the
/// error). A unix write blocks while the host application is not reading; here every write is bounded, and this
/// bound is far above any healthy reader's pause.
const WRITE_STALL: Duration = Duration::from_secs(30);

/// The channel this process was started with: its first argument, when it names a pipe.
pub(crate) fn take_child_end() -> Option<ChildEnd> {
    runecraft_ipc::channel::windows::take_child_end()
}

/// The pipe, opened and split into its halves. A pipe that cannot be opened (the host application gone, or a
/// name that is not its pipe) is a usage error before any plugin code, as a unix child without its descriptor is.
pub(crate) fn split(end: ChildEnd) -> (Tx, Rx) {
    end.connect(0).unwrap_or_else(|e| {
        eprintln!("summoner-host: the control pipe: {e}");
        std::process::exit(2);
    })
}

pub(crate) fn write(tx: &mut Tx, frame: &[u8]) -> io::Result<()> {
    tx.send(frame, &[], Instant::now() + WRITE_STALL)
}

pub(crate) fn receive(rx: &mut Rx, buf: &mut [u8], got: &mut Vec<Object>) -> Receive {
    match rx.recv(buf, got, None) {
        Ok(RecvStatus::Data(n)) => Receive::Data(n),
        // No deadline was given, so a timeout cannot happen; treated as the peer gone, never as data.
        Ok(RecvStatus::Eof | RecvStatus::TimedOut) => Receive::PeerClosed,
        // A refused record (its header, its object list, or an object that could not be taken).
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Receive::Refused,
        Err(_) => Receive::PeerClosed,
    }
}

/// After a header-only `scanned`, as on unix ([`super`]'s callers): read and drop what arrives until the host
/// application closes, for at most `bound`. True when its EOF (or a broken pipe) was seen within it.
pub(crate) fn wait_for_eof(sock: &mut Rx, bound: Duration) -> bool {
    let until = Instant::now() + bound;
    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() >= until {
            return false;
        }
        let mut objs = Vec::new();
        match sock.recv(&mut buf, &mut objs, Some(until)) {
            Ok(RecvStatus::Eof) => return true,
            Ok(RecvStatus::TimedOut) => return false,
            // Dropped: the objects close with `objs`.
            Ok(RecvStatus::Data(_)) => {}
            Err(_) => return true, // a broken pipe: the host application is gone, as an EOF
        }
    }
}

pub(crate) fn shutdown(rx: &Rx) {
    let _ = rx.shutdown();
}

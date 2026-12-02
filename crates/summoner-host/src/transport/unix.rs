use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use super::Receive;

pub(crate) type Tx = UnixStream;
pub(crate) type Rx = UnixStream;
pub(crate) type Object = OwnedFd;

pub(crate) fn take_child_end() -> Option<OwnedFd> {
    runecraft_ipc::process::unix::take_fd3()
}

pub(crate) fn split(fd: OwnedFd) -> (Tx, Rx) {
    let rx = UnixStream::from(fd);
    let tx = rx.try_clone().expect("clone the socket");
    (tx, rx)
}

pub(crate) fn write(tx: &mut Tx, frame: &[u8]) -> io::Result<()> {
    tx.write_all(frame)
}

pub(crate) fn receive(rx: &mut Rx, buf: &mut [u8], got: &mut Vec<Object>) -> Receive {
    match runecraft_ipc::uds::recv_with_fds(&*rx, buf, got) {
        Ok(0) => Receive::PeerClosed,
        Ok(n) => Receive::Data(n),
        Err(e) if e.kind() == io::ErrorKind::InvalidData && e.raw_os_error().is_none() => {
            Receive::Refused
        }
        Err(_) => Receive::PeerClosed,
    }
}

/// After a header-only `scanned` ("then wait for the host application's EOF"): nothing
/// more can follow on this connection (summoner-proto's decoder has refused the header), so the child reads and drops
/// what arrives until the host application closes, for at most `bound`, then ends as after a shutdown. The bound is the
/// host application's own send stall, `summoner_scan::scan::SEND_TIMEOUT` (2 s, the scan supervisor's socket write
/// timeout): the host application's constant, never a copy. True when the host application's EOF was seen within it.
pub(crate) fn wait_for_eof(sock: &mut Rx, bound: Duration) -> bool {
    use std::io::Read;
    let until = Instant::now() + bound;
    let mut buf = [0u8; 4096];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || sock.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        match (&*sock).read(&mut buf) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return false;
            }
            Err(_) => return true, // a reset: the host application is gone, as an EOF
        }
    }
}

pub(crate) fn shutdown(rx: &Rx) {
    let _ = rx.shutdown(std::net::Shutdown::Both);
}

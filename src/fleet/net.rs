//! Outbound connection setup and connections with an absolute deadline.
//!
//! Socket timeouts apply to each read, so a peer that sends one byte at a time
//! can hold a connection, and the thread serving it, forever.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Connect to the first reachable address of `address` within `timeout`.
pub fn connect(address: &str, timeout: Duration) -> io::Result<TcpStream> {
    let deadline = Instant::now() + timeout;
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "no address resolved");
    let candidates: Vec<_> = address.to_socket_addrs()?.collect();
    for (index, candidate) in candidates.iter().enumerate() {
        // An address that never answers must not use up the others' time.
        let left = deadline.saturating_duration_since(Instant::now());
        let share = left / (candidates.len() - index) as u32;
        if share.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(candidate, share) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// A TCP stream that fails when one operation takes longer than `idle` or the
/// whole conversation longer than `total`.
#[derive(Debug)]
pub struct DeadlineStream {
    stream: TcpStream,
    idle: Duration,
    deadline: Instant,
}

impl DeadlineStream {
    pub fn new(stream: TcpStream, idle: Duration, total: Duration) -> Self {
        Self {
            stream,
            idle,
            deadline: Instant::now() + total,
        }
    }

    fn allowance(&self) -> io::Result<Option<Duration>> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "connection deadline exceeded",
            ));
        }
        Ok(Some(left.min(self.idle)))
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.allowance()?)?;
        self.stream.read(buffer)
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.allowance()?)?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_trickling_peer_cannot_outlive_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Every byte arrives well within the idle timeout.
            while stream.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let stream = connect(&address, Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        let mut stream =
            DeadlineStream::new(stream, Duration::from_secs(5), Duration::from_millis(200));
        let error = stream.read_to_end(&mut Vec::new()).unwrap_err();
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ),
            "{error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(4));
        drop(stream);
        peer.join().unwrap();
    }

    #[test]
    fn an_unreachable_destination_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        drop(listener);
        assert!(connect(&address, Duration::from_secs(1)).is_err());
        assert!(connect("not an address", Duration::from_secs(1)).is_err());
    }
}

//! A TCP proxy on loopback that adds a round-trip time.
//!
//! Every chunk read from one side is written to the other half the round-trip time after it
//! was read, in each direction, so each request and each response pays the delay wherever it
//! falls in a connection, and chunks keep their spacing (a stream is delayed, not slowed). A
//! new connection also pays one whole round trip before its first byte goes upstream: the
//! client's connect to the proxy completes at once on loopback, where over a real network the
//! TCP handshake would have taken that round trip. Bandwidth, loss and TLS are not modelled.
//!
//! The proxy counts connections and bytes in each direction, and keeps the first line of what
//! each connection sent first (an HTTP/1.1 request line, or the HTTP/2 preface), so a run can
//! say what each browser asked for and over which HTTP version.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::Result;

/// How many chunks may wait in one direction of one connection before reading stops until
/// they are written (with [`CHUNK`], 64 MiB).
const QUEUED_CHUNKS: usize = 1024;
/// The most read at once.
const CHUNK: usize = 64 * 1024;
/// The most first lines kept (one per connection).
const KEPT_LINES: usize = 10_000;
/// The longest first line kept, in bytes.
const LINE_BYTES: usize = 200;

/// When a chunk goes out: the proxy's one rule for delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delay {
    rtt: Duration,
}

/// Which way a chunk travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From the browser to the server.
    Up,
    /// From the server to the browser.
    Down,
}

impl Delay {
    /// A delay of `rtt` per round trip.
    pub fn new(rtt: Duration) -> Self {
        Self { rtt }
    }

    /// When a chunk read at `read_at`, on a connection accepted at `accepted`, is written:
    /// half the round trip after it was read, and upstream never before the connection's
    /// handshake round trip has passed. With a zero round trip, `read_at` itself.
    pub fn due(&self, direction: Direction, accepted: Instant, read_at: Instant) -> Instant {
        let half = self.rtt / 2;
        match direction {
            Direction::Up => read_at.max(accepted + self.rtt) + half,
            Direction::Down => read_at + half,
        }
    }
}

/// What went through the proxy so far. Take a [`Counts`] before and after a load and subtract.
#[derive(Debug, Default)]
struct Stats {
    connections: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    first_lines: Mutex<Vec<String>>,
}

/// A snapshot of the proxy's counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Connections accepted.
    pub connections: u64,
    /// Bytes from browsers to the server.
    pub bytes_up: u64,
    /// Bytes from the server to browsers.
    pub bytes_down: u64,
    /// The first line each connection sent, in the order they arrived.
    pub first_lines: Vec<String>,
}

impl Counts {
    /// What happened between `earlier` and `self`.
    pub fn since(&self, earlier: &Counts) -> Counts {
        Counts {
            connections: self.connections.saturating_sub(earlier.connections),
            bytes_up: self.bytes_up.saturating_sub(earlier.bytes_up),
            bytes_down: self.bytes_down.saturating_sub(earlier.bytes_down),
            first_lines: self
                .first_lines
                .get(earlier.first_lines.len()..)
                .unwrap_or_default()
                .to_vec(),
        }
    }
}

/// A running proxy. Dropping it stops accepting; connections already open run to their end.
pub struct DelayProxy {
    addr: SocketAddr,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl DelayProxy {
    /// A proxy on an ephemeral loopback port forwarding to `upstream` with `delay`.
    pub fn start(upstream: SocketAddr, delay: Delay) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let stats = Arc::new(Stats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let accepting = {
            let (stats, stop) = (stats.clone(), stop.clone());
            std::thread::Builder::new()
                .name("proxy-accept".into())
                .spawn(move || accept_loop(listener, upstream, delay, stats, stop))?
        };
        Ok(Self {
            addr,
            stats,
            stop,
            accepting: Some(accepting),
        })
    }

    /// Where browsers connect.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The counters now.
    pub fn counts(&self) -> Counts {
        Counts {
            connections: self.stats.connections.load(Ordering::SeqCst),
            bytes_up: self.stats.bytes_up.load(Ordering::SeqCst),
            bytes_down: self.stats.bytes_down.load(Ordering::SeqCst),
            first_lines: self
                .stats
                .first_lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }
}

impl Drop for DelayProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept loop, which then sees the flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.accepting.take() {
            let _ = t.join();
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    upstream: SocketAddr,
    delay: Delay,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
) {
    for incoming in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(client) = incoming else { continue };
        let accepted = Instant::now();
        stats.connections.fetch_add(1, Ordering::SeqCst);
        let stats = stats.clone();
        let _ = std::thread::Builder::new()
            .name("proxy-conn".into())
            .spawn(move || {
                if let Ok(server) = TcpStream::connect(upstream) {
                    relay(client, server, accepted, delay, stats);
                }
            });
    }
}

/// Pumps both directions of one connection until both have ended.
fn relay(client: TcpStream, server: TcpStream, accepted: Instant, delay: Delay, stats: Arc<Stats>) {
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (Ok(client2), Ok(server2)) = (client.try_clone(), server.try_clone()) else {
        return;
    };
    let up = {
        let stats = stats.clone();
        std::thread::spawn(move || pump(client, server, Direction::Up, accepted, delay, &stats))
    };
    pump(server2, client2, Direction::Down, accepted, delay, &stats);
    let _ = up.join();
}

/// A chunk on its way, or the end of the direction.
enum Item {
    Data(Instant, Vec<u8>),
    End(Instant),
}

/// Reads `from` and writes to `to`, each chunk at its due time, until `from` ends; then ends
/// `to`'s write side at the same delay.
fn pump(
    mut from: TcpStream,
    to: TcpStream,
    direction: Direction,
    accepted: Instant,
    delay: Delay,
    stats: &Stats,
) {
    let (tx, rx): (SyncSender<Item>, Receiver<Item>) = sync_channel(QUEUED_CHUNKS);
    let writer = std::thread::spawn(move || write_due(to, rx));
    let mut buf = vec![0u8; CHUNK];
    let mut first = direction == Direction::Up;
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let now = Instant::now();
        let counter = match direction {
            Direction::Up => &stats.bytes_up,
            Direction::Down => &stats.bytes_down,
        };
        counter.fetch_add(n as u64, Ordering::SeqCst);
        if first {
            first = false;
            keep_first_line(stats, &buf[..n]);
        }
        if tx
            .send(Item::Data(
                delay.due(direction, accepted, now),
                buf[..n].to_vec(),
            ))
            .is_err()
        {
            break;
        }
    }
    let _ = tx.send(Item::End(delay.due(direction, accepted, Instant::now())));
    drop(tx);
    let _ = writer.join();
}

fn write_due(mut to: TcpStream, rx: Receiver<Item>) {
    for item in rx {
        let (due, data) = match item {
            Item::Data(due, data) => (due, Some(data)),
            Item::End(due) => (due, None),
        };
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        match data {
            Some(data) => {
                if to.write_all(&data).is_err() {
                    let _ = to.shutdown(Shutdown::Both);
                    return;
                }
            }
            None => {
                let _ = to.shutdown(Shutdown::Write);
                return;
            }
        }
    }
}

/// Keeps the first line of `chunk` (up to [`LINE_BYTES`], non-printable bytes as `.`).
fn keep_first_line(stats: &Stats, chunk: &[u8]) {
    let end = chunk
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(chunk.len())
        .min(LINE_BYTES);
    let line: String = chunk[..end]
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    let mut lines = stats
        .first_lines
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if lines.len() < KEPT_LINES {
        lines.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// An upstream on loopback: takes one connection, reads everything the client sends until
    /// it ends its side, hands that over, then answers `reply` cut into `chunks` and closes.
    fn upstream(reply: Vec<u8>, chunks: Vec<usize>) -> (SocketAddr, Receiver<Vec<u8>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            s.read_to_end(&mut got).unwrap();
            tx.send(got).unwrap();
            write_chunked(&mut s, &reply, &chunks);
        });
        (addr, rx)
    }

    fn write_chunked(s: &mut TcpStream, bytes: &[u8], chunks: &[usize]) {
        let mut rest = bytes;
        let mut sizes = chunks.iter().cycle();
        while !rest.is_empty() {
            let n = (*sizes.next().unwrap_or(&1)).clamp(1, rest.len());
            s.write_all(&rest[..n]).unwrap();
            s.flush().unwrap();
            rest = &rest[n..];
        }
    }

    /// Sends `request` through a proxy with `delay` in `chunks`, ends the write side, and
    /// returns what came back and what the upstream got.
    fn round_trip(
        delay: Delay,
        request: &[u8],
        up_chunks: &[usize],
        reply: &[u8],
        down_chunks: &[usize],
    ) -> (Vec<u8>, Vec<u8>, Counts) {
        let (addr, got) = upstream(reply.to_vec(), down_chunks.to_vec());
        let proxy = DelayProxy::start(addr, delay).unwrap();
        let mut c = TcpStream::connect(proxy.addr()).unwrap();
        write_chunked(&mut c, request, up_chunks);
        c.shutdown(Shutdown::Write).unwrap();
        let mut back = Vec::new();
        c.read_to_end(&mut back).unwrap();
        let upstream_got = got.recv().unwrap();
        (back, upstream_got, proxy.counts())
    }

    #[test]
    fn bytes_pass_intact_both_ways_and_are_counted() {
        let request = b"GET /orders HTTP/1.1\r\nhost: x\r\n\r\nand a body".to_vec();
        let reply: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let (back, got, counts) = round_trip(
            Delay::new(Duration::ZERO),
            &request,
            &[7, 1, 30],
            &reply,
            &[4096, 3],
        );
        assert_eq!(got, request);
        assert_eq!(back, reply);
        assert_eq!(counts.connections, 1);
        assert_eq!(counts.bytes_up, request.len() as u64);
        assert_eq!(counts.bytes_down, reply.len() as u64);
        // The first read may hold fewer bytes than the request line, but never another line.
        assert_eq!(counts.first_lines.len(), 1);
        assert!("GET /orders HTTP/1.1".starts_with(&counts.first_lines[0]));
    }

    #[test]
    fn a_delayed_proxy_passes_bytes_intact_too() {
        let request = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
        let reply = b"some answer".to_vec();
        let (back, got, _) = round_trip(
            Delay::new(Duration::from_millis(2)),
            &request,
            &[3],
            &reply,
            &[2],
        );
        assert_eq!((got, back), (request, reply));
    }

    #[test]
    fn a_zero_delay_adds_none() {
        let d = Delay::new(Duration::ZERO);
        let accepted = Instant::now();
        let later = accepted + Duration::from_millis(5);
        assert_eq!(d.due(Direction::Up, accepted, accepted), accepted);
        assert_eq!(d.due(Direction::Up, accepted, later), later);
        assert_eq!(d.due(Direction::Down, accepted, later), later);
    }

    #[test]
    fn each_direction_pays_half_and_a_new_connection_a_whole_round_trip_first() {
        let ms = Duration::from_millis;
        let d = Delay::new(ms(100));
        let t0 = Instant::now();
        // A request sent at once waits for the handshake round trip, then half a round trip.
        assert_eq!(d.due(Direction::Up, t0, t0), t0 + ms(150));
        assert_eq!(d.due(Direction::Up, t0, t0 + ms(30)), t0 + ms(150));
        // Later requests on the same connection pay half.
        assert_eq!(d.due(Direction::Up, t0, t0 + ms(400)), t0 + ms(450));
        // Responses pay half.
        assert_eq!(d.due(Direction::Down, t0, t0 + ms(150)), t0 + ms(200));
        // Due times never go backwards within a direction, so chunks keep their order.
        let reads = [0, 10, 99, 100, 101, 500];
        for w in reads.windows(2) {
            for dir in [Direction::Up, Direction::Down] {
                assert!(d.due(dir, t0, t0 + ms(w[0])) <= d.due(dir, t0, t0 + ms(w[1])));
            }
        }
    }

    #[test]
    fn counts_since_an_earlier_snapshot() {
        let a = Counts {
            connections: 2,
            bytes_up: 10,
            bytes_down: 100,
            first_lines: vec!["GET /a HTTP/1.1".into()],
        };
        let b = Counts {
            connections: 3,
            bytes_up: 15,
            bytes_down: 160,
            first_lines: vec!["GET /a HTTP/1.1".into(), "GET /b HTTP/1.1".into()],
        };
        assert_eq!(
            b.since(&a),
            Counts {
                connections: 1,
                bytes_up: 5,
                bytes_down: 60,
                first_lines: vec!["GET /b HTTP/1.1".into()],
            }
        );
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]
        #[test]
        fn any_chunking_passes_bytes_intact(
            request in proptest::collection::vec(proptest::num::u8::ANY, 1..4000),
            reply in proptest::collection::vec(proptest::num::u8::ANY, 0..20_000),
            up in proptest::collection::vec(1usize..600, 1..8),
            down in proptest::collection::vec(1usize..3000, 1..8),
        ) {
            let (back, got, counts) = round_trip(Delay::new(Duration::ZERO), &request, &up, &reply, &down);
            proptest::prop_assert_eq!(&got, &request);
            proptest::prop_assert_eq!(&back, &reply);
            proptest::prop_assert_eq!(counts.bytes_up, request.len() as u64);
        }
    }
}

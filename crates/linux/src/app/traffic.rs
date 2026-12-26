//! How much each app sends and receives.
//!
//! Without root, the kernel only counts bytes for each TCP connection, which `ss` also shows. It
//! says which control group opened each one, so there is no need to look for it in the open files of
//! every process. It does not count those of UDP, which QUIC and most calls use.

use monitor_core::Step;
use std::{
    collections::HashMap,
    io, mem,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

use libc::c_int;
use monitor_core::FailureCause;

pub(super) const SOURCE: &str = "NETLINK_SOCK_DIAG";

/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Traffic {
    pub(super) received: u64,
    pub(super) sent: u64,
}

impl Traffic {
    pub(super) fn add(&mut self, other: Self) {
        self.received += other.received;
        self.sent += other.sent;
    }

    fn since(self, earlier: Self) -> Self {
        Self {
            received: self.received.saturating_sub(earlier.received),
            sent: self.sent.saturating_sub(earlier.sent),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Connection {
    /// Never used for another one.
    cookie: u64,
    group: u64,
    local: IpAddr,
    remote: IpAddr,
    /// Since it was opened.
    traffic: Traffic,
}

impl Connection {
    /// Between two programs of this machine, so not over the network.
    fn is_internal(&self) -> bool {
        self.remote.to_canonical().is_loopback() || self.remote == self.local
    }
}

/// What each control group sent and received between two samples, and how long that was.
pub(super) struct Exchanged {
    pub(super) elapsed: Duration,
    by_group: HashMap<u64, Traffic>,
}

impl Exchanged {
    pub(super) fn of(&self, group: u64) -> Traffic {
        self.by_group.get(&group).copied().unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct TrafficMeter {
    previous: Option<(Instant, HashMap<u64, Traffic>)>,
}

impl TrafficMeter {
    /// `None` until two samples exist.
    pub(super) fn sample(
        &mut self,
        step: Step,
        now: Instant,
    ) -> Result<Option<Exchanged>, FailureCause> {
        let previous = self.previous.take().filter(|_| step == Step::Delta);
        let mut connections = list(libc::AF_INET)?;
        connections.extend(list(libc::AF_INET6)?);
        connections.retain(|connection| !connection.is_internal());
        let exchanged = previous.map(|(then, before)| Exchanged {
            elapsed: now.duration_since(then),
            by_group: exchanged_since(&before, &connections),
        });
        let totals = connections.iter().map(|open| (open.cookie, open.traffic));
        self.previous = Some((now, totals.collect()));
        Ok(exchanged)
    }
}

/// `before` has the traffic of each connection by its cookie.
fn exchanged_since(before: &HashMap<u64, Traffic>, now: &[Connection]) -> HashMap<u64, Traffic> {
    let mut by_group: HashMap<u64, Traffic> = HashMap::new();
    for connection in now {
        // One that is new was opened since then, because every one is listed.
        let earlier = before.get(&connection.cookie).copied().unwrap_or_default();
        let traffic = connection.traffic.since(earlier);
        by_group.entry(connection.group).or_default().add(traffic);
    }
    by_group
}

/// Asks the kernel for every TCP connection of one family of addresses.
fn list(family: c_int) -> Result<Vec<Connection>, FailureCause> {
    let socket = connect()?;
    let request = request(family as u8);
    // SAFETY: the pointer and length are those of `request`, which outlives the call.
    let sent = unsafe {
        libc::send(
            socket.as_raw_fd(),
            request.as_ptr().cast(),
            request.len(),
            0,
        )
    };
    if sent < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut connections = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        // SAFETY: the kernel writes at most the length of `buffer` into it.
        let length = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if length < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if parse_messages(&buffer[..length as usize], &mut connections)? {
            return Ok(connections);
        }
    }
}

fn connect() -> io::Result<OwnedFd> {
    let kind = libc::SOCK_DGRAM | libc::SOCK_CLOEXEC;
    // SAFETY: it takes three integers and no pointers.
    let socket = unsafe { libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_SOCK_DIAG) };
    if socket < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel just returned this descriptor, and nothing else has it.
    let socket = unsafe { OwnedFd::from_raw_fd(socket) };
    // The kernel answers at once. This is only so that the collector can never hang.
    let timeout = libc::timeval {
        tv_sec: 1,
        tv_usec: 0,
    };
    // SAFETY: the pointer and length are those of `timeout`, which outlives the call.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const timeout).cast(),
            mem::size_of_val(&timeout) as libc::socklen_t,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

const SOCK_DIAG_BY_FAMILY: u16 = 20;
/// Of `struct nlmsghdr`.
const HEADER: usize = 16;
/// Of `struct inet_diag_msg`.
const MESSAGE: usize = 72;

/// A `struct nlmsghdr` and a `struct inet_diag_req_v2`.
fn request(family: u8) -> Vec<u8> {
    const LENGTH: u32 = HEADER as u32 + 56;
    /// Adds a `struct tcp_info` to each answer.
    const WITH_INFO: u8 = 1 << (INET_DIAG_INFO - 1);
    /// All that may still send or receive: neither those that only listen nor those that are over.
    const STATES: u32 = {
        let (established, syn_sent, fin_wait_1, fin_wait_2) = (1, 2, 4, 5);
        let (close_wait, last_ack, closing) = (8, 9, 11);
        1 << established
            | 1 << syn_sent
            | 1 << fin_wait_1
            | 1 << fin_wait_2
            | 1 << close_wait
            | 1 << last_ack
            | 1 << closing
    };
    let flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
    let mut request = Vec::with_capacity(LENGTH as usize);
    request.extend(LENGTH.to_ne_bytes());
    request.extend(SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    request.extend(flags.to_ne_bytes());
    // A sequence number and an address, neither of which is needed here.
    request.extend([0; 8]);
    request.extend([family, libc::IPPROTO_TCP as u8, WITH_INFO, 0]);
    request.extend(STATES.to_ne_bytes());
    // Which connection, when asking for only one.
    request.resize(LENGTH as usize, 0);
    request
}

const INET_DIAG_INFO: u16 = 2;
const INET_DIAG_CGROUP_ID: u16 = 21;

/// Returns whether that was the end of the list.
fn parse_messages(
    mut bytes: &[u8],
    connections: &mut Vec<Connection>,
) -> Result<bool, FailureCause> {
    const DONE: u16 = libc::NLMSG_DONE as u16;
    const ERROR: u16 = libc::NLMSG_ERROR as u16;
    while !bytes.is_empty() {
        let length = u32_at(bytes, 0).ok_or(FailureCause::Malformed)? as usize;
        let kind = u16_at(bytes, 4).ok_or(FailureCause::Malformed)?;
        let body = bytes.get(HEADER..length).ok_or(FailureCause::Malformed)?;
        match kind {
            DONE => return Ok(true),
            ERROR => {
                let code = u32_at(body, 0).ok_or(FailureCause::Malformed)? as i32;
                return Err(io::Error::from_raw_os_error(-code).into());
            }
            SOCK_DIAG_BY_FAMILY => connections.extend(parse_connection(body)?),
            _ => {}
        }
        bytes = bytes.get(aligned(length)..).unwrap_or_default();
    }
    Ok(false)
}

/// `None` for one that has no information because it just closed.
fn parse_connection(body: &[u8]) -> Result<Option<Connection>, FailureCause> {
    // After four bytes about the state, and two ports.
    const LOCAL: usize = 8;
    const REMOTE: usize = 24;
    const COOKIE: usize = 44;
    let mut attributes = body.get(MESSAGE..).ok_or(FailureCause::Malformed)?;
    let address = |start| address_at(body[0], body, start).ok_or(FailureCause::Malformed);
    let (local, remote) = (address(LOCAL)?, address(REMOTE)?);
    let cookie = u64_at(body, COOKIE).ok_or(FailureCause::Malformed)?;

    let mut group = None;
    let mut traffic = None;
    while !attributes.is_empty() {
        let length = u16_at(attributes, 0).ok_or(FailureCause::Malformed)? as usize;
        let kind = u16_at(attributes, 2).ok_or(FailureCause::Malformed)?;
        let value = attributes.get(4..length).ok_or(FailureCause::Malformed)?;
        match kind {
            INET_DIAG_INFO => traffic = Some(parse_info(value).ok_or(FailureCause::Missing)?),
            INET_DIAG_CGROUP_ID => group = u64_at(value, 0),
            _ => {}
        }
        attributes = attributes.get(aligned(length)..).unwrap_or_default();
    }
    let Some(traffic) = traffic else {
        return Ok(None);
    };
    Ok(Some(Connection {
        cookie,
        // Older kernels do not say it.
        group: group.ok_or(FailureCause::Missing)?,
        local,
        remote,
        traffic,
    }))
}

/// Of a `struct tcp_info`. Older kernels have a shorter one.
fn parse_info(info: &[u8]) -> Option<Traffic> {
    const ACKNOWLEDGED: usize = 120;
    const RECEIVED: usize = 128;
    Some(Traffic {
        received: u64_at(info, RECEIVED)?,
        sent: u64_at(info, ACKNOWLEDGED)?,
    })
}

fn address_at(family: u8, bytes: &[u8], start: usize) -> Option<IpAddr> {
    if c_int::from(family) == libc::AF_INET {
        Some(Ipv4Addr::from(array_at::<4>(bytes, start)?).into())
    } else {
        Some(Ipv6Addr::from(array_at::<16>(bytes, start)?).into())
    }
}

/// Netlink starts everything at a multiple of four bytes.
fn aligned(length: usize) -> usize {
    length.next_multiple_of(4)
}

fn array_at<const N: usize>(bytes: &[u8], start: usize) -> Option<[u8; N]> {
    bytes.get(start..start + N)?.try_into().ok()
}

fn u16_at(bytes: &[u8], start: usize) -> Option<u16> {
    array_at(bytes, start).map(u16::from_ne_bytes)
}

fn u32_at(bytes: &[u8], start: usize) -> Option<u32> {
    array_at(bytes, start).map(u32::from_ne_bytes)
}

fn u64_at(bytes: &[u8], start: usize) -> Option<u64> {
    array_at(bytes, start).map(u64::from_ne_bytes)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };

    use super::*;

    fn traffic(received: u64, sent: u64) -> Traffic {
        Traffic { received, sent }
    }

    fn connection(cookie: u64, group: u64, traffic: Traffic) -> Connection {
        Connection {
            cookie,
            group,
            local: [10, 0, 0, 1].into(),
            remote: [1, 1, 1, 1].into(),
            traffic,
        }
    }

    #[test]
    fn adds_up_what_each_group_exchanged() {
        let before = [
            (1, traffic(100, 10)),
            (2, traffic(5, 5)),
            (9, traffic(7, 7)),
        ]
        .into();
        let now = [
            connection(1, 50, traffic(150, 10)),
            connection(2, 50, traffic(5, 8)),
            // Opened since then.
            connection(3, 60, traffic(20, 30)),
        ];
        let exchanged = Exchanged {
            elapsed: Duration::from_secs(1),
            by_group: exchanged_since(&before, &now),
        };
        assert_eq!(exchanged.of(50), traffic(50, 3));
        assert_eq!(exchanged.of(60), traffic(20, 30));
        assert_eq!(exchanged.of(70), traffic(0, 0));
    }

    #[test]
    fn leaves_out_what_stays_in_the_machine() {
        let to = |remote: IpAddr| Connection {
            remote,
            ..connection(1, 1, Traffic::default())
        };
        assert!(to([127, 0, 0, 1].into()).is_internal());
        assert!(to(Ipv6Addr::LOCALHOST.into()).is_internal());
        assert!(to(Ipv4Addr::LOCALHOST.to_ipv6_mapped().into()).is_internal());
        assert!(to([10, 0, 0, 1].into()).is_internal(), "its own address");
        assert!(!to([10, 0, 0, 2].into()).is_internal());
    }

    fn message(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut message = Vec::new();
        message.extend((HEADER as u32 + body.len() as u32).to_ne_bytes());
        message.extend(kind.to_ne_bytes());
        message.extend([0; 10]);
        message.extend(body);
        message
    }

    #[test]
    fn says_why_the_kernel_refused() {
        let parse = |bytes: &[u8]| parse_messages(bytes, &mut Vec::new());
        let error = message(2, &(-libc::ENOENT).to_ne_bytes());
        assert_eq!(parse(&error), Err(FailureCause::Missing));
        assert_eq!(parse(&message(3, &[0; 4])), Ok(true));
        assert_eq!(parse(&[]), Ok(false));
        assert_eq!(parse(&[1, 2, 3]), Err(FailureCause::Malformed));
        // Without anything after the message, and without the control group.
        let mut body = vec![0; MESSAGE];
        assert_eq!(parse(&message(SOCK_DIAG_BY_FAMILY, &body)), Ok(false));
        body.extend(140u16.to_ne_bytes());
        body.extend(INET_DIAG_INFO.to_ne_bytes());
        body.resize(MESSAGE + 140, 0);
        let without_group = message(SOCK_DIAG_BY_FAMILY, &body);
        assert_eq!(parse(&without_group), Err(FailureCause::Missing));
    }

    #[test]
    fn counts_the_bytes_of_a_live_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        client.write_all(&[7; 5000]).unwrap();
        server.read_exact(&mut [0; 5000]).unwrap();

        let own = fs_group();
        let connections = list(libc::AF_INET).unwrap();
        let received = |open: &&Connection| open.traffic.received == 5000 && open.group == own;
        let found = connections.iter().find(received).expect("it is listed");
        assert!(found.is_internal());
    }

    /// The control group of this process.
    fn fs_group() -> u64 {
        use std::os::unix::fs::MetadataExt;
        let text = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let path = text.lines().find_map(|line| line.strip_prefix("0::"));
        let folder = format!("/sys/fs/cgroup{}", path.unwrap());
        std::fs::metadata(folder).unwrap().ino()
    }
}

//! Sockets (`std/net/system.tsr`). None of them ever waits: a task that would
//! have to tries again when others had their turn.

use super::Run;
use crate::run::{Machine, Stop};
use crate::value::Value;
use std::io::{Error, ErrorKind, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket,
};

/// An open socket.
#[derive(Debug)]
pub enum Socket {
    Listener(TcpListener),
    Stream(TcpStream),
    Datagrams(UdpSocket),
}

/// The `Place` of an address.
fn place(a: SocketAddr) -> Value {
    let (v6, bits) = match a.ip() {
        IpAddr::V4(ip) => (false, u128::from(ip.to_bits())),
        IpAddr::V6(ip) => (true, ip.to_bits()),
    };
    Value::Many(vec![
        Value::Bool(v6),
        Value::Int((bits >> 64) as i128),
        Value::Int((bits & u128::from(u64::MAX)) as i128),
        Value::Int(a.port().into()),
    ])
}

fn address(m: &Machine<'_>, v: &Value) -> Result<SocketAddr, Stop> {
    let v = m.follow(v)?.clone();
    let parts = m.many(&v)?;
    let n = |i: usize| m.int(&parts[i]).map(|n| n as u64);
    let (high, low, port) = (n(1)?, n(2)?, n(3)? as u16);
    let ip = if matches!(parts[0], Value::Bool(true)) {
        Ipv6Addr::from_bits(u128::from(high) << 64 | u128::from(low)).into()
    } else {
        IpAddr::from(Ipv4Addr::from_bits(low as u32))
    };
    Ok(SocketAddr::new(ip, port))
}

/// The `Failed` of `std/runtime`.
pub(super) fn failed(e: &Error) -> Value {
    // An error that the system doesn't know is "invalid argument".
    let number = e.raw_os_error().unwrap_or(22);
    Value::Many(vec![Value::Int(number.into())])
}

/// The result of a call, or a stop until there is news.
pub(super) fn outcome(m: &mut Machine<'_>, r: Result<Value, Error>) -> Result<Value, Stop> {
    match r {
        Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(m.await_socket()),
        _ => m.heard(),
    }
    Ok(Value::result(r.map_err(|e| failed(&e))))
}

/// Keeps an open socket, and gives its `SystemSocket`.
fn keep(m: &mut Machine<'_>, s: Socket) -> Value {
    let free = m.sockets.iter().position(Option::is_none);
    let n = free.unwrap_or(m.sockets.len());
    if free.is_none() {
        m.sockets.push(None);
    }
    m.sockets[n] = Some(s);
    Value::Many(vec![Value::Int(n as i128)])
}

fn socket<'m>(m: &'m mut Machine<'_>, v: &Value) -> Result<&'m mut Socket, Stop> {
    let v = m.follow(v)?.clone();
    let n = m.int(&m.many(&v)?[0])? as usize;
    match m.sockets.get_mut(n) {
        Some(Some(s)) => Ok(s),
        _ => crate::run::panic("the socket is closed"),
    }
}

fn wrong() -> Error {
    ErrorKind::InvalidInput.into()
}

fn stream(s: TcpStream) -> Result<Socket, Error> {
    s.set_nonblocking(true)?;
    s.set_nodelay(true)?;
    Ok(Socket::Stream(s))
}

fn opened(
    m: &mut Machine<'_>,
    at: &Value,
    f: impl FnOnce(SocketAddr) -> Result<Socket, Error>,
) -> Result<Value, Stop> {
    m.suspension_point()?;
    let s = f(address(m, at)?).map(|s| keep(m, s));
    outcome(m, s)
}

pub const TABLE: &[(&str, Run)] = &[
    ("SystemSocket.listen", |m, _, a| {
        opened(m, &a[0], |at| {
            let s = TcpListener::bind(at)?;
            s.set_nonblocking(true)?;
            Ok(Socket::Listener(s))
        })
    }),
    ("SystemSocket.connect", |m, _, a| {
        opened(m, &a[0], |at| stream(TcpStream::connect(at)?))
    }),
    ("SystemSocket.datagrams", |m, _, a| {
        opened(m, &a[0], |at| {
            let s = UdpSocket::bind(at)?;
            s.set_nonblocking(true)?;
            Ok(Socket::Datagrams(s))
        })
    }),
    ("SystemSocket.next", |m, _, a| {
        m.suspension_point()?;
        let next = match socket(m, &a[0])? {
            Socket::Listener(s) => s.accept().and_then(|(s, _)| stream(s)),
            _ => Err(wrong()),
        };
        let next = next.map(|s| keep(m, s));
        outcome(m, next)
    }),
    ("SystemSocket.receive", |m, _, a| {
        m.suspension_point()?;
        let max = m.int(&a[1])?.clamp(0, 1 << 24) as usize;
        let mut data = vec![0; max];
        let read = match socket(m, &a[0])? {
            Socket::Stream(s) => s.read(&mut data),
            _ => Err(wrong()),
        };
        let read = read.map(|n| {
            data.truncate(n);
            Value::Bytes(data.into())
        });
        outcome(m, read)
    }),
    ("SystemSocket.send", |m, _, a| {
        m.suspension_point()?;
        let data = m.bytes(&a[1])?.clone();
        let sent = match socket(m, &a[0])? {
            Socket::Stream(s) => s.write(&data),
            _ => Err(wrong()),
        };
        outcome(m, sent.map(|n| Value::Int(n as i128)))
    }),
    ("SystemSocket.send_one", |m, _, a| {
        m.suspension_point()?;
        let data = m.bytes(&a[1])?.clone();
        let to = address(m, &a[2])?;
        let sent = match socket(m, &a[0])? {
            Socket::Datagrams(s) => s.send_to(&data, to),
            _ => Err(wrong()),
        };
        outcome(m, sent.map(|_| Value::Unit))
    }),
    ("SystemSocket.receive_one", |m, _, a| {
        m.suspension_point()?;
        let mut data = vec![0; 65536];
        let got = loop {
            let got = match socket(m, &a[0])? {
                Socket::Datagrams(s) => s.recv_from(&mut data),
                _ => Err(wrong()),
            };
            // An earlier datagram reached nobody.
            match &got {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
                _ => break got,
            }
        };
        let got = got.map(|(n, from)| {
            data.truncate(n);
            Value::Many(vec![Value::Bytes(data.into()), place(from)])
        });
        outcome(m, got)
    }),
    ("SystemSocket.place", |m, _, a| {
        let there = matches!(a[1], Value::Bool(true));
        let at = match socket(m, &a[0])? {
            Socket::Listener(s) => s.local_addr(),
            Socket::Stream(s) if there => s.peer_addr(),
            Socket::Stream(s) => s.local_addr(),
            Socket::Datagrams(s) => s.local_addr(),
        };
        outcome(m, at.map(place))
    }),
    ("SystemSocket.end", |m, _, a| {
        let sends = matches!(a[1], Value::Bool(true));
        if let Socket::Stream(s) = socket(m, &a[0])? {
            // It fails when the connection has ended already.
            let _ = s.shutdown(if sends {
                Shutdown::Write
            } else {
                Shutdown::Read
            });
        }
        Ok(Value::Unit)
    }),
    ("SystemSocket.at_once", |m, _, a| {
        let on = matches!(a[1], Value::Bool(true));
        if let Socket::Stream(s) = socket(m, &a[0])? {
            let _ = s.set_nodelay(on);
        }
        Ok(Value::Unit)
    }),
    ("SystemSocket.close", |m, _, a| {
        let v = m.follow(&a[0])?.clone();
        let n = m.int(&m.many(&v)?[0])? as usize;
        m.sockets[n] = None;
        Ok(Value::Unit)
    }),
];

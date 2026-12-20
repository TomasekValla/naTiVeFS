//! Name lookup for systems without `/etc/resolv.conf` (Android / Termux).
//!
//! The Linux headless builds are static musl binaries; musl reads its DNS servers only from
//! `/etc/resolv.conf`, which Android does not have (Termux keeps its copy in `$PREFIX/etc/resolv.conf`).
//! There every lookup would fail, so the HTTP clients get this small resolver instead: plain DNS over UDP
//! (A and AAAA, TCP when a reply is truncated) to the servers of Termux's file, or public ones.
//! Everywhere else the system resolver is used and this code does nothing.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};

/// Used when no resolv.conf can be read at all.
const FALLBACK: [IpAddr; 2] = [IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))];
const TIMEOUT: Duration = Duration::from_secs(4);

/// Adds the resolver to an HTTP client builder when the system has no `/etc/resolv.conf`.
pub fn apply(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    if cfg!(target_os = "linux") && !std::path::Path::new("/etc/resolv.conf").exists() {
        builder.dns_resolver(Arc::new(Resolver { servers: servers() }))
    } else {
        builder
    }
}

/// Termux's resolv.conf (`$PREFIX/etc/resolv.conf`), else the public fallback.
fn servers() -> Vec<IpAddr> {
    let prefix = std::env::var("PREFIX").unwrap_or_else(|_| "/data/data/com.termux/files/usr".into());
    let text = std::fs::read_to_string(format!("{prefix}/etc/resolv.conf")).unwrap_or_default();
    let found = parse_resolv_conf(&text);
    if found.is_empty() {
        FALLBACK.to_vec()
    } else {
        found
    }
}

pub(crate) fn parse_resolv_conf(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            (parts.next() == Some("nameserver")).then(|| parts.next()).flatten()
        })
        // "fe80::1%wlan0": the zone is not needed for a query over the default route
        .filter_map(|s| s.split('%').next().and_then(|a| a.parse().ok()))
        .collect()
}

struct Resolver {
    servers: Vec<IpAddr>,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let servers = self.servers.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs = lookup(&servers, &host).await?;
            let iter: Addrs = Box::new(addrs.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(iter)
        })
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

async fn lookup(servers: &[IpAddr], host: &str) -> Result<Vec<IpAddr>, BoxError> {
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)]);
    }
    let mut last: BoxError = format!("no DNS server answered for {host}").into();
    for &server in servers {
        let mut out = Vec::new();
        // IPv4 first: most mobile networks reach every server over it
        for qtype in [1u16, 28] {
            match query(SocketAddr::new(server, 53), host, qtype).await {
                Ok(mut a) => out.append(&mut a),
                Err(e) => last = e,
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Err(last)
}

async fn query(server: SocketAddr, host: &str, qtype: u16) -> Result<Vec<IpAddr>, BoxError> {
    let id = fastrand::u16(..);
    let packet = build_query(id, host, qtype)?;
    let bind: SocketAddr = if server.is_ipv4() { "0.0.0.0:0".parse()? } else { "[::]:0".parse()? };
    let sock = tokio::net::UdpSocket::bind(bind).await?;
    sock.connect(server).await?;
    sock.send(&packet).await?;
    let mut buf = vec![0u8; 1500];
    let n = loop {
        let n = tokio::time::timeout(TIMEOUT, sock.recv(&mut buf)).await??;
        // a stray or late reply of another query: wait for ours
        if n >= 2 && u16::from_be_bytes([buf[0], buf[1]]) == id {
            break n;
        }
    };
    let reply = &buf[..n];
    if reply.len() > 2 && reply[2] & 0x02 != 0 {
        return query_tcp(server, &packet, id).await;
    }
    parse_reply(reply, id, qtype)
}

/// The same question over TCP (a reply too big for UDP).
async fn query_tcp(server: SocketAddr, packet: &[u8], id: u16) -> Result<Vec<IpAddr>, BoxError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let qtype = u16::from_be_bytes([packet[packet.len() - 4], packet[packet.len() - 3]]);
    let work = async {
        let mut s = tokio::net::TcpStream::connect(server).await?;
        let mut msg = (packet.len() as u16).to_be_bytes().to_vec();
        msg.extend_from_slice(packet);
        s.write_all(&msg).await?;
        let mut len = [0u8; 2];
        s.read_exact(&mut len).await?;
        let mut reply = vec![0u8; u16::from_be_bytes(len) as usize];
        s.read_exact(&mut reply).await?;
        Ok::<_, BoxError>(reply)
    };
    let reply = tokio::time::timeout(TIMEOUT, work).await??;
    parse_reply(&reply, id, qtype)
}

pub(crate) fn build_query(id: u16, host: &str, qtype: u16) -> Result<Vec<u8>, BoxError> {
    let mut p = Vec::with_capacity(32 + host.len());
    p.extend_from_slice(&id.to_be_bytes());
    // recursion desired, one question
    p.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("invalid host name {host}").into());
        }
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.push(0);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    Ok(p)
}

/// The addresses of the given type in a reply (CNAME records are skipped: the server already follows them).
pub(crate) fn parse_reply(r: &[u8], id: u16, qtype: u16) -> Result<Vec<IpAddr>, BoxError> {
    let bad = || -> BoxError { "malformed DNS reply".into() };
    if r.len() < 12 || u16::from_be_bytes([r[0], r[1]]) != id {
        return Err(bad());
    }
    let rcode = r[3] & 0x0f;
    if rcode == 3 {
        return Err("host not found".into());
    }
    if rcode != 0 {
        return Err(format!("DNS server error {rcode}").into());
    }
    let qd = u16::from_be_bytes([r[4], r[5]]) as usize;
    let an = u16::from_be_bytes([r[6], r[7]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        pos = skip_name(r, pos).ok_or_else(bad)? + 4;
    }
    let mut out = Vec::new();
    for _ in 0..an {
        pos = skip_name(r, pos).ok_or_else(bad)?;
        let h = r.get(pos..pos + 10).ok_or_else(bad)?;
        let (ty, len) = (u16::from_be_bytes([h[0], h[1]]), u16::from_be_bytes([h[8], h[9]]) as usize);
        let data = r.get(pos + 10..pos + 10 + len).ok_or_else(bad)?;
        match (ty, len) {
            (1, 4) if qtype == 1 => out.push(IpAddr::V4(Ipv4Addr::new(data[0], data[1], data[2], data[3]))),
            (28, 16) if qtype == 28 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(data);
                out.push(IpAddr::V6(Ipv6Addr::from(b)));
            }
            _ => {}
        }
        pos += 10 + len;
    }
    Ok(out)
}

/// Position after a (possibly compressed) name.
fn skip_name(r: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let len = *r.get(pos)? as usize;
        if len == 0 {
            return Some(pos + 1);
        }
        if len & 0xc0 == 0xc0 {
            return Some(pos + 2);
        }
        pos += 1 + len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_nameservers_of_a_resolv_conf() {
        let t = "# Termux\nnameserver 8.8.4.4\nsearch lan\nnameserver fe80::1%wlan0\nnameserver nonsense\n";
        assert_eq!(parse_resolv_conf(t), vec!["8.8.4.4".parse::<IpAddr>().unwrap(), "fe80::1".parse().unwrap()]);
    }

    #[test]
    fn a_reply_with_a_cname_and_two_addresses_gives_the_addresses() {
        let mut r = build_query(0x1234, "tvfs.example.org", 1).unwrap();
        r[2] = 0x81;
        r[3] = 0x80;
        r[7] = 3; // three answers
        // CNAME pointing at the question name, then two A records (names compressed to offset 12)
        r.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xc0, 12]);
        r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 7]);
        r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 8]);
        let got = parse_reply(&r, 0x1234, 1).unwrap();
        assert_eq!(got, vec!["203.0.113.7".parse::<IpAddr>().unwrap(), "203.0.113.8".parse().unwrap()]);
        assert!(parse_reply(&r, 0x9999, 1).is_err(), "a reply to another query is refused");
    }

    #[tokio::test]
    async fn asks_a_dns_server_over_udp() {
        // a tiny DNS server on localhost that answers every A question with 192.0.2.5
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                let (n, from) = server.recv_from(&mut buf).await.unwrap();
                let mut r = buf[..n].to_vec();
                r[2] = 0x81;
                r[3] = 0x80;
                let qtype = u16::from_be_bytes([r[n - 4], r[n - 3]]);
                if qtype == 1 {
                    r[7] = 1;
                    r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 5]);
                }
                server.send_to(&r, from).await.unwrap();
            }
        });
        let got = query(addr, "files.example.net", 1).await.unwrap();
        assert_eq!(got, vec!["192.0.2.5".parse::<IpAddr>().unwrap()]);
        assert!(query(addr, "files.example.net", 28).await.unwrap().is_empty());
    }
}

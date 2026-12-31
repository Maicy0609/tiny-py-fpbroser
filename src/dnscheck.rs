//! DNS leak detection: find out which resolver the outside world sees.
//!
//! A fingerprint browser is only as private as its DNS path. mihomo's
//! fake-ip mode answers A/AAAA queries locally, but every other record type
//! (TXT, MX, CNAME, ...) is forwarded to the configured upstream resolvers.
//! If those upstreams sit on the local network, the recursive resolver
//! attaches an EDNS Client Subnet with the real home subnet, and any
//! leak-test site can read it.
//!
//! The probe below asks a TXT record that echoes back what the authoritative
//! server observed: Google's `o-o.myaddr.l.google.com` returns the resolver
//! address and, when the resolver sends one, the client subnet it attached.

use std::net::UdpSocket;
use std::time::Duration;

/// Google's diagnostic TXT record. It answers with the address of the
/// resolver that queried Google, plus the EDNS client subnet, if any.
pub const PROBE_NAME: &str = "o-o.myaddr.l.google.com";
/// mihomo's fake-ip DNS address, where TXT queries are forwarded upstream.
pub const PROBE_SERVER: &str = "198.18.0.2";

// Ranges that public resolvers use, so a remote lookup can be told apart
// from one handled by the local network. Cloudflare's 1.1.1.1 answers from
// 1.1.1.1 and 2400:cb00::/32, Google from 8.8.8.8, Quad9 from 9.9.9.9.
const PROXY_RESOLVER_HINTS: &[&str] = &[
    "1.1.1.1",
    "1.0.0.1",
    "8.8.8.8",
    "8.8.4.4",
    "9.9.9.9",
    "104.16.",
    "2400:cb00",
    "2606:4700",
    "2001:4860",
    "2620:fe",
];

/// What the authoritative server saw for our probe query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsResult {
    /// The resolver that reached Google, when the probe answered.
    pub resolver: Option<String>,
    /// The EDNS client subnet the resolver disclosed, when it sent one.
    pub client_subnet: Option<String>,
    /// The raw TXT strings, or the failure message.
    pub raw: String,
}

impl DnsResult {
    /// True when the resolver disclosed a client subnet (a real leak).
    #[must_use]
    pub const fn leaked(&self) -> bool {
        self.client_subnet.is_some()
    }

    /// True when the resolver looks like a public one rather than a local ISP.
    #[must_use]
    pub fn resolved_remotely(&self) -> bool {
        self.resolver
            .as_deref()
            .is_some_and(|r| PROXY_RESOLVER_HINTS.iter().any(|hint| r.contains(hint)))
    }
}

/// Build a DNS query packet for `name` (qtype 16 is TXT).
#[must_use]
pub fn encode_query(name: &str) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend_from_slice(&[0x4D, 0x42, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.') {
        packet.push(u8::try_from(part.len()).unwrap_or(u8::MAX));
        packet.extend_from_slice(part.as_bytes());
    }
    packet.push(0);
    packet.extend_from_slice(&[0, 16, 0, 1]); // TXT, IN
    packet
}

/// Offset just past a (possibly compressed) domain name.
const fn skip_name(data: &[u8], mut offset: usize) -> usize {
    while offset < data.len() {
        let length = data[offset] as usize;
        if length == 0 {
            return offset + 1;
        }
        if length & 0xC0 == 0xC0 {
            return offset + 2;
        }
        offset += 1 + length;
    }
    offset
}

/// Pull the TXT strings out of a DNS response.
#[must_use]
pub fn parse_txt(data: &[u8]) -> Vec<String> {
    if data.len() < 12 {
        return Vec::new();
    }
    let qdcount = u16::from_be_bytes([data[4], data[5]]) as usize;
    let ancount = u16::from_be_bytes([data[6], data[7]]) as usize;
    let mut offset = 12;
    for _ in 0..qdcount {
        offset = skip_name(data, offset) + 4;
    }
    let mut values = Vec::new();
    for _ in 0..ancount {
        offset = skip_name(data, offset);
        if offset + 10 > data.len() {
            break;
        }
        let rtype = u16::from_be_bytes([data[offset], data[offset + 1]]);
        let rdlength = u16::from_be_bytes([data[offset + 8], data[offset + 9]]) as usize;
        offset += 10;
        let Some(rdata) = data.get(offset..offset + rdlength) else {
            break;
        };
        offset += rdlength;
        if rtype != 16 {
            continue;
        }
        let mut index = 0;
        while index < rdata.len() {
            let size = rdata[index] as usize;
            let end = (index + 1 + size).min(rdata.len());
            values.push(String::from_utf8_lossy(&rdata[index + 1..end]).into_owned());
            index += 1 + size;
        }
    }
    values
}

/// Query the probe record and report what the authoritative server saw.
#[must_use]
pub fn query_probe() -> DnsResult {
    query_probe_at(PROBE_SERVER, PROBE_NAME, Duration::from_secs(5))
}

fn query_probe_at(server: &str, name: &str, timeout: Duration) -> DnsResult {
    let exchange = (|| -> std::io::Result<Vec<u8>> {
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        sock.set_read_timeout(Some(timeout))?;
        sock.send_to(&encode_query(name), (server, 53))?;
        let mut buf = [0u8; 4096];
        let (n, _) = sock.recv_from(&mut buf)?;
        Ok(buf[..n].to_vec())
    })();
    let data = match exchange {
        Ok(data) => data,
        Err(exc) => {
            return DnsResult {
                resolver: None,
                client_subnet: None,
                raw: format!("query failed: {exc}"),
            };
        }
    };
    let values = parse_txt(&data);
    let raw = values.join(" | ");
    let client_subnet = values.iter().find_map(|value| {
        let rest = value.split("edns0-client-subnet").nth(1)?.trim_start();
        let token = rest.split_whitespace().next()?;
        let (ip, prefix) = token.split_once('/')?;
        (ip.parse::<std::net::Ipv4Addr>().is_ok() && prefix.parse::<u32>().is_ok())
            .then(|| token.to_owned())
    });
    // The bare address in the response is the resolver that reached Google.
    let resolver = values
        .iter()
        .find(|value| value.parse::<std::net::IpAddr>().is_ok())
        .cloned();
    DnsResult {
        resolver,
        client_subnet,
        raw,
    }
}

/// A one-line summary for the console.
#[must_use]
pub fn describe(result: &DnsResult) -> String {
    if result.resolver.is_none() && result.raw.contains("failed") {
        return format!("DNS probe failed: {}", result.raw);
    }
    let mut parts = vec![format!(
        "resolver {}",
        result.resolver.as_deref().unwrap_or("unknown")
    )];
    if let Some(subnet) = &result.client_subnet {
        parts.push(format!("client subnet {subnet} (LEAK)"));
    } else {
        parts.push("no client subnet".to_owned());
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_packet_is_well_formed() {
        let packet = encode_query("example.com");
        assert_eq!(&packet[..2], &[0x4D, 0x42]);
        assert!(packet.windows(8).any(|w| w == b"\x07example"));
        assert_eq!(&packet[packet.len() - 4..], &[0, 16, 0, 1]);
    }

    #[test]
    fn parse_txt_reads_the_answer() {
        // A real TXT answer: one record, two length-prefixed strings.
        let mut answer = vec![0x4D, 0x42, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
        answer.extend_from_slice(b"\x03o-o\x06myaddr\x06google\x03com\x00");
        answer.extend_from_slice(&[0, 16, 0, 1]);
        answer.extend_from_slice(&[0xC0, 0x0C]); // name pointer to the question
        let rdata: &[u8] = b"\x071.2.3.4\x1eedns0-client-subnet 5.6.7.0/24";
        answer.extend_from_slice(&[0, 16, 0, 1, 0, 0, 0, 60]);
        answer.extend_from_slice(&u16::try_from(rdata.len()).unwrap().to_be_bytes());
        answer.extend_from_slice(rdata);
        assert_eq!(
            parse_txt(&answer),
            ["1.2.3.4", "edns0-client-subnet 5.6.7.0/24"]
        );
    }

    #[test]
    fn result_flags_a_leak() {
        let leaked = DnsResult {
            resolver: Some("47.1.2.3".to_owned()),
            client_subnet: Some("124.240.18.0/24".to_owned()),
            raw: String::new(),
        };
        assert!(leaked.leaked());
        assert!(!leaked.resolved_remotely());
        assert!(describe(&leaked).contains("LEAK"));
    }

    #[test]
    fn result_without_subnet_is_clean() {
        let clean = DnsResult {
            resolver: Some("1.1.1.1".to_owned()),
            client_subnet: None,
            raw: String::new(),
        };
        assert!(!clean.leaked());
        assert!(clean.resolved_remotely());
        assert!(describe(&clean).contains("no client subnet"));
    }

    #[test]
    fn failed_query_is_reported() {
        let failed = DnsResult {
            resolver: None,
            client_subnet: None,
            raw: "query failed: timed out".to_owned(),
        };
        assert!(!failed.leaked());
        assert!(describe(&failed).contains("failed"));
    }
}

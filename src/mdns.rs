//! A tiny mDNS responder for this PC's own `<name>.local` (used with "Install as app").
//!
//! Why: Android asks for `.local` names with a "legacy unicast" query (from a random port, with an ID) and
//! only accepts a unicast reply that repeats the ID and the question (RFC 6762 §6.7). Windows' built-in
//! responder answers with a multicast packet with ID 0 and no question, which Android ignores, so the
//! name never resolves on the phone. This answers those queries the way the RFC asks. Other queries get the
//! usual mDNS reply. It only ever answers for the one name, with this PC's LAN address.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Result;

pub const MDNS_PORT: u16 = 5353;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const TYPE_NSEC: u16 = 47;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;
const CLASS_ANY: u16 = 255;

pub struct Responder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// The port it listens on (5353, except in tests).
    pub port: u16,
}

impl Responder {
    /// Answer for `name` (e.g. `dp-win.local`). `ip` is asked for on every query, so a new address is used right away.
    pub fn start(name: &str, port: u16, ip: impl Fn() -> Option<Ipv4Addr> + Send + 'static) -> Result<Responder> {
        use socket2::{Domain, Protocol, Socket, Type};
        let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        sock.set_reuse_address(true)?; // Windows and avahi have port 5353 open as well
        sock.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
        let sock: UdpSocket = sock.into();
        if let Some(lan) = ip() {
            // Without the group only direct queries arrive, which is still what Android sends first.
            let _ = sock.join_multicast_v4(&GROUP, &lan);
            let _ = socket2::SockRef::from(&sock).set_multicast_if_v4(&lan);
        }
        let _ = sock.set_multicast_loop_v4(false);
        sock.set_read_timeout(Some(Duration::from_millis(500)))?;
        let port = sock.local_addr()?.port();
        let (stop, name) = (Arc::new(AtomicBool::new(false)), name.to_ascii_lowercase());
        let flag = stop.clone();
        let thread = std::thread::Builder::new().name("mdns".into()).spawn(move || {
            let mut buf = [0u8; 1500];
            while !flag.load(Ordering::SeqCst) {
                let Ok((n, SocketAddr::V4(src))) = sock.recv_from(&mut buf) else { continue };
                if !local_source(src.ip()) {
                    continue;
                }
                let Some(lan) = ip() else { continue };
                if let Some(out) = answer(&buf[..n], &name, lan, src.port()) {
                    let to = if out.unicast { src } else { SocketAddrV4::new(GROUP, MDNS_PORT) };
                    let _ = sock.send_to(&out.packet, to);
                }
            }
        })?;
        Ok(Responder { stop, thread: Some(thread), port })
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Only devices on the local network get answers.
fn local_source(ip: &Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

pub struct Out {
    pub packet: Vec<u8>,
    /// Send to the asker (legacy or "unicast response" queries) instead of the multicast group.
    pub unicast: bool,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]))
}

/// A name at `pos`, lower-cased, and the position after it. Compressed names don't occur in questions: refused.
fn read_name(b: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    loop {
        let len = *b.get(pos)? as usize;
        pos += 1;
        if len == 0 {
            return Some((name, pos));
        }
        if len > 63 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(b.get(pos..pos + len)?).to_ascii_lowercase());
        pos += len;
    }
}

fn push_name(out: &mut Vec<u8>, name: &str) {
    for label in name.split('.').filter(|l| !l.is_empty()) {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
}

fn push_record(out: &mut Vec<u8>, name: &str, rtype: u16, class: u16, ttl: u32, rdata: &[u8]) {
    push_name(out, name);
    out.extend_from_slice(&rtype.to_be_bytes());
    out.extend_from_slice(&class.to_be_bytes());
    out.extend_from_slice(&ttl.to_be_bytes());
    out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    out.extend_from_slice(rdata);
}

/// The reply to one received packet, if it asks for `name` (already lower-case). `src_port` is where it came from.
pub fn answer(q: &[u8], name: &str, ip: Ipv4Addr, src_port: u16) -> Option<Out> {
    let flags = u16_at(q, 2)?;
    if flags & 0x8000 != 0 || (flags >> 11) & 0xf != 0 {
        return None; // a response, or not a standard query
    }
    let count = u16_at(q, 4)?;
    let (mut pos, mut want_a, mut want_aaaa, mut qu) = (12, false, false, false);
    for _ in 0..count.min(16) {
        let (qname, next) = read_name(q, pos)?;
        let (qtype, qclass) = (u16_at(q, next)?, u16_at(q, next + 2)?);
        pos = next + 4;
        let class = qclass & 0x7fff;
        if qname == name && (class == CLASS_IN || class == CLASS_ANY) {
            want_a |= qtype == TYPE_A || qtype == TYPE_ANY;
            want_aaaa |= qtype == TYPE_AAAA;
            qu |= qclass & 0x8000 != 0;
        }
    }
    if !want_a && !want_aaaa {
        return None;
    }
    // A legacy resolver sends from a random port and wants the ID and the question back, over unicast.
    let legacy = src_port != MDNS_PORT;
    let (class, ttl) = if legacy { (CLASS_IN, 10) } else { (CLASS_IN | 0x8000, 120) };
    let mut out = Vec::with_capacity(96);
    if legacy {
        out.extend_from_slice(&q[0..2]);
    } else {
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&0x8400u16.to_be_bytes()); // response, authoritative
    out.extend_from_slice(&(if legacy { count } else { 0 }).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // one answer
    out.extend_from_slice(&[0, 0, 0, 0]);
    if legacy {
        out.extend_from_slice(&q[12..pos]);
    }
    if want_a {
        push_record(&mut out, name, TYPE_A, class, ttl, &ip.octets());
    } else {
        // There is no IPv6 address: say so, or the asker waits for one.
        let mut nsec = Vec::new();
        push_name(&mut nsec, name);
        nsec.extend_from_slice(&[0, 1, 0x40]); // block 0, one byte, only type A exists
        push_record(&mut out, name, TYPE_NSEC, class, ttl, &nsec);
    }
    Some(Out { packet: out, unicast: legacy || qu })
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 51);

    /// What the Android phone sent for `dp-win.local` (captured on the network), A record, class IN.
    fn android_query() -> Vec<u8> {
        let mut q = vec![0x80, 0xbd, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
        q.extend_from_slice(b"\x06dp-win\x05local\x00");
        q.extend_from_slice(&[0, 1, 0, 1]);
        q
    }

    fn query(name: &str, qtype: u16, qclass: u16) -> Vec<u8> {
        let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        push_name(&mut q, name);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&qclass.to_be_bytes());
        q
    }

    #[test]
    fn android_legacy_query_gets_a_unicast_reply_with_its_id_and_question() {
        let q = android_query();
        let out = answer(&q, "dp-win.local", IP, 59826).unwrap();
        assert!(out.unicast);
        let p = &out.packet;
        assert_eq!(&p[0..2], &[0x80, 0xbd], "the query's ID");
        assert_eq!(u16_at(p, 2), Some(0x8400));
        assert_eq!((u16_at(p, 4), u16_at(p, 6)), (Some(1), Some(1)), "one question repeated, one answer");
        assert_eq!(&p[12..12 + (q.len() - 12)], &q[12..], "the question is repeated");
        assert_eq!(&p[p.len() - 4..], &IP.octets(), "the address");
        let ttl_at = p.len() - 4 - 2 - 4;
        assert!(u32::from_be_bytes(p[ttl_at..ttl_at + 4].try_into().unwrap()) <= 10, "legacy replies have a short TTL");
        assert_eq!(u16_at(p, ttl_at - 2), Some(CLASS_IN), "no cache-flush bit for legacy replies");
    }

    #[test]
    fn mdns_query_gets_the_usual_multicast_reply() {
        let out = answer(&query("dp-win.local", TYPE_A, CLASS_IN), "dp-win.local", IP, MDNS_PORT).unwrap();
        assert!(!out.unicast);
        assert_eq!(&out.packet[0..2], &[0, 0]);
        assert_eq!(u16_at(&out.packet, 4), Some(0), "no question in it");
        assert_eq!(&out.packet[out.packet.len() - 4..], &IP.octets());
        // Asked for a unicast reply (the QU bit).
        assert!(answer(&query("dp-win.local", TYPE_A, CLASS_IN | 0x8000), "dp-win.local", IP, MDNS_PORT).unwrap().unicast);
    }

    #[test]
    fn name_match_ignores_case_and_other_names_get_nothing() {
        assert!(answer(&query("DP-Win.LOCAL", TYPE_A, CLASS_IN), "dp-win.local", IP, 40000).is_some());
        assert!(answer(&query("other.local", TYPE_A, CLASS_IN), "dp-win.local", IP, 40000).is_none());
        assert!(answer(&query("dp-win.local", 16, CLASS_IN), "dp-win.local", IP, 40000).is_none(), "TXT isn't ours");
    }

    #[test]
    fn aaaa_is_answered_with_nsec_so_the_asker_does_not_wait() {
        let out = answer(&query("dp-win.local", TYPE_AAAA, CLASS_IN), "dp-win.local", IP, 40000).unwrap();
        let p = &out.packet;
        // The record type after the repeated question and the name.
        let name_len = "dp-win.local".len() + 2;
        let rr = 12 + name_len + 4 + name_len;
        assert_eq!(u16_at(p, rr), Some(TYPE_NSEC));
        assert_eq!(&p[p.len() - 3..], &[0, 1, 0x40]);
    }

    #[test]
    fn responses_and_junk_are_ignored() {
        let mut resp = android_query();
        resp[2] = 0x84; // QR set
        assert!(answer(&resp, "dp-win.local", IP, 40000).is_none());
        assert!(answer(&[], "dp-win.local", IP, 40000).is_none());
        assert!(answer(&android_query()[..20], "dp-win.local", IP, 40000).is_none(), "cut off in the name");
        let mut pointer = android_query();
        pointer[12] = 0xc0; // a compression pointer where a label should be
        assert!(answer(&pointer, "dp-win.local", IP, 40000).is_none());
        let mut many = android_query();
        many[5] = 0xff; // claims 255 questions but has one
        assert!(answer(&many, "dp-win.local", IP, 40000).is_none());
    }

    #[test]
    fn answers_a_query_sent_straight_to_its_socket() {
        let r = Responder::start("dp-win.local", 0, || Some(IP)).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        client.send_to(&android_query(), (Ipv4Addr::LOCALHOST, r.port)).unwrap();
        let mut buf = [0u8; 512];
        let (n, _) = client.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[0..2], &[0x80, 0xbd]);
        assert_eq!(&buf[n - 4..n], &IP.octets());
        r.stop();
    }
}

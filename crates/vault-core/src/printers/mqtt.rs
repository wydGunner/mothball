//! MQTT 3.1.1, only the part needed here.

use super::*;

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

pub(super) fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    let mut n = body.len();
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

pub fn connect_packet(client_id: &str, user: &str, pass: &str, keepalive: u16) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, "MQTT");
    b.push(4); // protocol level 3.1.1
    b.push(0xC2); // username, password, clean session
    b.extend_from_slice(&keepalive.to_be_bytes());
    put_str(&mut b, client_id);
    put_str(&mut b, user);
    put_str(&mut b, pass);
    packet(0x10, &b)
}

pub fn subscribe_packet(id: u16, topic: &str) -> Vec<u8> {
    let mut b = id.to_be_bytes().to_vec();
    put_str(&mut b, topic);
    b.push(0); // QoS 0
    packet(0x82, &b)
}

pub fn publish_packet(topic: &str, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put_str(&mut b, topic);
    b.extend_from_slice(payload);
    packet(0x30, &b)
}

#[derive(Debug, PartialEq)]
pub enum Packet {
    ConnAck(u8),
    SubAck,
    Publish { topic: String, payload: Vec<u8> },
    PingResp,
    Other(u8),
}

/// Parses one complete packet from the front of `buf`; returns it and its length.
pub fn parse_packet(buf: &[u8]) -> Result<Option<(Packet, usize)>, String> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (mut len, mut mul, mut i) = (0usize, 1usize, 1usize);
    loop {
        let Some(&b) = buf.get(i) else { return Ok(None) };
        len += (b & 0x7F) as usize * mul;
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
        mul *= 128;
        if i > 4 {
            return Err("malformed packet length".into());
        }
    }
    if len > 16 * 1024 * 1024 {
        return Err("packet too large".into());
    }
    if buf.len() < i + len {
        return Ok(None);
    }
    let body = &buf[i..i + len];
    let kind = buf[0];
    let p = match kind >> 4 {
        2 => Packet::ConnAck(*body.get(1).unwrap_or(&255)),
        9 => Packet::SubAck,
        13 => Packet::PingResp,
        3 => {
            if body.len() < 2 {
                return Err("malformed publish".into());
            }
            let tl = u16::from_be_bytes([body[0], body[1]]) as usize;
            if body.len() < 2 + tl {
                return Err("malformed publish".into());
            }
            let topic = String::from_utf8_lossy(&body[2..2 + tl]).to_string();
            let qos = (kind >> 1) & 3;
            let start = 2 + tl + if qos > 0 { 2 } else { 0 };
            Packet::Publish { topic, payload: body.get(start..).unwrap_or(&[]).to_vec() }
        }
        _ => Packet::Other(kind),
    };
    Ok(Some((p, i + len)))
}

/// Shallow-recursive merge: objects merge, everything else replaces.
pub(super) fn merge(into: &mut Json, from: &Json) {
    if let (Json::Obj(a), Json::Obj(b)) = (&mut *into, from) {
        for (k, v) in b {
            match (a.get_mut(k), v) {
                (Some(cur @ Json::Obj(_)), Json::Obj(_)) => merge(cur, v),
                _ => {
                    a.insert(k.clone(), v.clone());
                }
            }
        }
    } else {
        *into = from.clone();
    }
}

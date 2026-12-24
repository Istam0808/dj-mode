//! Small pieces for the local web servers (the broadcast's listeners, the
//! phone remote, the guests' page): base64, SHA-1, an HTTP request head, WebSocket frames.
//! Written out here: the few lines needed don't justify a web stack.

use std::io::{self, Read, Write};
use std::net::{IpAddr, UdpSocket};

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// This computer's address on the local network (no packet is sent:
/// connecting a UDP socket only picks the route).
pub fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// The head of an HTTP request.
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// A WebSocket upgrade: the key to answer with.
    pub fn websocket_key(&self) -> Option<&str> {
        let upgrade = self.header("upgrade")?.eq_ignore_ascii_case("websocket");
        upgrade.then(|| self.header("sec-websocket-key")).flatten()
    }

    /// The length of the body, said once and as a plain number.
    pub fn content_length(&self) -> Option<usize> {
        let mut said = self.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-length")).map(|(_, v)| v);
        let n = said.next().filter(|v| v.bytes().all(|b| b.is_ascii_digit()))?;
        said.next().is_none().then(|| n.parse().ok()).flatten()
    }
}

/// Read a request head (up to the blank line, 8 KB at most), byte by byte
/// so nothing after it is taken.
pub fn read_request(r: &mut impl Read) -> io::Result<Request> {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if r.read(&mut b)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        head.push(b[0]);
        if head.len() > 8192 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "request head too long"));
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let target = first.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/").to_string();
    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    Ok(Request { method, path, headers })
}

/// The body after a request's head: of the length it says, `max` at most.
/// Nothing is set aside for a body before its length is known to be fine.
pub fn read_body(req: &Request, r: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidData, why);
    if req.header("transfer-encoding").is_some() {
        return Err(bad("a body in chunks"));
    }
    let len = req.content_length().ok_or_else(|| bad("no length of the body"))?;
    if len > max {
        return Err(bad("body too long"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(body)
}

/// A plain HTTP answer, closing the connection after.
pub fn respond(w: &mut impl Write, status: &str, kind: &str, body: &[u8]) -> io::Result<()> {
    respond_with(w, status, kind, &[], body)
}

/// The same, with more headers. One with a line break in it is refused: it
/// would be a header of somebody else's.
pub fn respond_with(w: &mut impl Write, status: &str, kind: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n", body.len());
    for (k, v) in headers {
        if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a line break in a header"));
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes())?;
    w.write_all(body)
}

/// The answer to a WebSocket key (RFC 6455).
pub fn websocket_accept(key: &str) -> String {
    base64(&sha1(format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", key.trim()).as_bytes()))
}

pub fn websocket_handshake(w: &mut impl Write, key: &str) -> io::Result<()> {
    w.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", websocket_accept(key)).as_bytes())
}

#[derive(Debug, PartialEq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close,
}

/// Messages from a browser are small; anything bigger is refused.
const MAX_MESSAGE: usize = 1 << 20;

/// One message from the client (masked frames; fragments joined).
pub fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    let mut message = Vec::new();
    let mut kind = None;
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h)?;
        let fin = h[0] & 0x80 != 0;
        let op = h[0] & 0x0F;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7F) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            len = u64::from_be_bytes(b);
        }
        if len as usize > MAX_MESSAGE || message.len() + len as usize > MAX_MESSAGE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "message too big"));
        }
        let mut mask = [0u8; 4];
        if masked {
            r.read_exact(&mut mask)?;
        }
        let mut payload = vec![0u8; len as usize];
        r.read_exact(&mut payload)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        let midway = kind.is_some();
        match op {
            // Control frames come whole, even between fragments; there a
            // ping (browsers send none of their own) is let go.
            0x8 => return Ok(Frame::Close),
            0x9 | 0xA if midway => continue,
            0x9 => return Ok(Frame::Ping(payload)),
            0xA => return Ok(Frame::Pong),
            0x0 => message.extend_from_slice(&payload),
            0x1 | 0x2 => {
                kind = Some(op);
                message = payload;
            }
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unknown frame")),
        }
        if fin {
            return Ok(match kind {
                Some(0x1) => Frame::Text(String::from_utf8(message).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))?),
                _ => Frame::Binary(message),
            });
        }
    }
}

/// One unmasked frame to the client.
pub fn write_frame(w: &mut impl Write, op: u8, payload: &[u8]) -> io::Result<()> {
    let mut head = vec![0x80 | op];
    match payload.len() {
        n if n < 126 => head.push(n as u8),
        n if n <= u16::MAX as usize => {
            head.push(126);
            head.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            head.push(127);
            head.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    head.extend_from_slice(payload);
    w.write_all(&head)
}

pub fn write_text(w: &mut impl Write, s: &str) -> io::Result<()> {
    write_frame(w, 0x1, s.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_http_wants_it() {
        assert_eq!(base64(b"source:hackme"), "c291cmNlOmhhY2ttZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn sha1_known_answers() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        let million = vec![b'a'; 1_000_000];
        assert_eq!(hex(&sha1(&million)), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn websocket_accept_from_the_rfc() {
        assert_eq!(websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn request_head() {
        let raw = b"GET /ws?x=1 HTTP/1.1\r\nHost: a\r\nUpgrade: WebSocket\r\nSec-WebSocket-Key: abc==\r\n\r\nNEXT";
        let mut r = &raw[..];
        let req = read_request(&mut r).unwrap();
        assert_eq!((req.method.as_str(), req.path.as_str()), ("GET", "/ws"));
        assert_eq!(req.header("host"), Some("a"));
        assert_eq!(req.websocket_key(), Some("abc=="));
        assert_eq!(r, b"NEXT", "nothing after the head is taken");
        let mut r = &b"GET / HTTP/1.1\r\nHost: a\r\n\r\n"[..];
        assert_eq!(read_request(&mut r).unwrap().websocket_key(), None);
    }

    #[test]
    fn request_body() {
        let read = |head: &str, body: &str, max| {
            let raw = format!("POST /x HTTP/1.1\r\n{head}\r\n{body}");
            let mut r = raw.as_bytes();
            let req = read_request(&mut r).unwrap();
            read_body(&req, &mut r, max).map(|b| String::from_utf8(b).unwrap()).map_err(|e| e.kind())
        };
        assert_eq!(read("Content-Length: 5\r\n", "helloNEXT", 5), Ok("hello".into()), "no more than its own");
        assert_eq!(read("content-length: 0\r\n", "", 5), Ok(String::new()));
        assert_eq!(read("Content-Length: 5\r\n", "hel", 5), Err(io::ErrorKind::UnexpectedEof));
        for bad in [
            "",
            "Content-Length: 6\r\n",
            "Content-Length: 99999999999999999999999\r\n",
            "Content-Length: -1\r\n",
            "Content-Length: +5\r\n",
            "Content-Length:\r\n",
            "Content-Length: 5\r\nContent-Length: 4\r\n",
            "Transfer-Encoding: chunked\r\n",
            "Content-Length: 5\r\nTransfer-Encoding: chunked\r\n",
        ] {
            assert_eq!(read(bad, "hello world", 5), Err(io::ErrorKind::InvalidData), "{bad:?}");
        }
    }

    #[test]
    fn answers_and_their_headers() {
        let mut w = Vec::new();
        respond(&mut w, "200 OK", "text/plain", b"hi").unwrap();
        assert_eq!(w, b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\nhi");
        let mut w = Vec::new();
        respond_with(&mut w, "200 OK", "text/plain", &[("X-A", "1"), ("X-B", "2")], b"hi").unwrap();
        assert!(String::from_utf8(w).unwrap().ends_with("Connection: close\r\nX-A: 1\r\nX-B: 2\r\n\r\nhi"));
        // Nothing gets a header of its own in through another's value.
        for (k, v) in [("X-A", "1\r\nSet-Cookie: a=b"), ("X-A", "1\n"), ("X-A\r\nB", "1"), ("X-A: 2\r", "1")] {
            let mut w = Vec::new();
            assert!(respond_with(&mut w, "200 OK", "text/plain", &[(k, v)], b"hi").is_err() && w.is_empty(), "{k:?}: {v:?}");
        }
    }

    /// A frame as a browser sends it: masked.
    fn client_frame(op: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let mut f = vec![if fin { 0x80 } else { 0 } | op];
        match payload.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= 65535 => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        f
    }

    #[test]
    fn frames_both_ways() {
        // The RFC's masked "Hello".
        let mut r = &[0x81u8, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58][..];
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Text("Hello".into()));
        // A ping; fragments with a ping between them; long lengths.
        let mut raw = client_frame(0x9, true, b"p");
        raw.extend(client_frame(0x1, false, "Привет, ".as_bytes()));
        raw.extend(client_frame(0x9, true, b"p"));
        raw.extend(client_frame(0x0, true, "мир".as_bytes()));
        let big = vec![b'x'; 70000];
        raw.extend(client_frame(0x2, true, &big));
        raw.extend(client_frame(0x1, true, &vec![b'y'; 300]));
        raw.extend(client_frame(0x8, true, b""));
        let mut r = &raw[..];
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Ping(b"p".to_vec()));
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Text("Привет, мир".into()));
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Binary(big));
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Text("y".repeat(300)));
        assert_eq!(read_frame(&mut r).unwrap(), Frame::Close);
        assert!(read_frame(&mut r).is_err());
        // Out: unmasked, the right length form.
        let mut w = Vec::new();
        write_text(&mut w, "Hello").unwrap();
        assert_eq!(w, [0x81, 0x05, b'H', b'e', b'l', b'l', b'o']);
        let mut w = Vec::new();
        write_text(&mut w, &"z".repeat(200)).unwrap();
        assert_eq!(&w[..4], &[0x81, 126, 0, 200]);
        let mut w = Vec::new();
        write_frame(&mut w, 0x2, &vec![0; 70000]).unwrap();
        assert_eq!(&w[..10], &[0x82, 127, 0, 0, 0, 0, 0, 1, 0x11, 0x70]);
        // Too big is refused.
        let mut raw = vec![0x82, 0xFF];
        raw.extend_from_slice(&(10u64 << 20).to_be_bytes());
        assert!(read_frame(&mut &raw[..]).is_err());
    }
}

//! Host-side check of the TLS client (runs on Linux with std):
//!
//!     cargo run -p tls --example fetch -- <host> <port> <path> [extra-ca.pem] [1.2|1.3]
//!
//! Prints the negotiated version and cipher suite and the response, or the error the
//! browser would show.

use std::io::{Read, Write};
use std::net::TcpStream;

struct Tcp(TcpStream);

impl tls::Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<usize, isize> {
        self.0.write(data).map_err(|_| -5)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, isize> {
        self.0.read(buf).map_err(|_| -5)
    }
}

fn random(buf: &mut [u8]) {
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).expect("/dev/urandom");
}

fn now() -> Option<u64> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("usage: fetch <host> <port> <path> [extra-ca.pem] [1.2|1.3]");
        std::process::exit(2);
    }
    let mut trust = tls::Trust::mozilla();
    if let Some(ca) = a.get(4).filter(|s| !s.is_empty() && *s != "-") {
        let n = trust.add_pem(&std::fs::read(ca).expect("read CA file"));
        println!("added {n} CA certificate(s) from {ca}");
    }
    let versions: &[&'static tls::rustls::SupportedProtocolVersion] = match a.get(5).map(|s| s.as_str()) {
        Some("1.2") => &[&tls::rustls::version::TLS12],
        Some("1.3") => &[&tls::rustls::version::TLS13],
        _ => &[&tls::rustls::version::TLS13, &tls::rustls::version::TLS12],
    };
    let platform = tls::Platform { random, unix_time: now };
    let config = tls::client_config_versions(&platform, trust, versions).expect("config");
    let tcp = TcpStream::connect((a[1].as_str(), a[2].parse::<u16>().expect("port"))).expect("connect");
    let t0 = std::time::Instant::now();
    let mut s = match tls::TlsStream::connect(config, &a[1], Tcp(tcp)) {
        Ok(s) => s,
        Err(e) => {
            println!("error: {e} [{:?}]", e.kind());
            std::process::exit(1);
        }
    };
    let info = s.info();
    println!("handshake: {} {} in {:?}", info.version, info.suite, t0.elapsed());
    let req = format!("GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", a[3], a[1]);
    s.write_all(req.as_bytes()).expect("write");
    let body = s.read_to_end(16 << 20).expect("read");
    s.close();
    println!("received {} bytes", body.len());
    println!("{}", String::from_utf8_lossy(&body[..body.len().min(600)]));
}

#!/usr/bin/env python3
"""Small HTTPS test server for Ochre's TLS client.

    python3 tests/tls/server.py --cert good-ec.pem --key good-ec.key [--port 8443] [--tls 1.2|1.3|any]
    python3 tests/tls/server.py --redirect-to https://10.0.2.2:8443/ --port 8080   (plain HTTP)

Pages: /            HTML page naming the negotiated protocol and cipher
       /chunked     body sent with Transfer-Encoding: chunked
       /big         300 KB body with Content-Length
       /redirect    301 to /
       /gzip        gzip-encoded body (Content-Encoding: gzip)

The guest reaches the host at 10.0.2.2; the server binds 127.0.0.1 only.
"""
import argparse
import gzip
import http.server
import ssl
import sys


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    redirect_to = None

    def log_message(self, fmt, *args):
        sys.stderr.write("server: " + (fmt % args) + "\n")

    def send_body(self, body, ctype="text/html; charset=utf-8", extra=()):
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.redirect_to:
            self.send_response(301)
            self.send_header("Location", self.redirect_to)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        conn = self.connection
        proto = conn.version() if hasattr(conn, "version") else "plain"
        suite = conn.cipher()[0] if hasattr(conn, "cipher") else "-"
        if self.path == "/redirect":
            self.send_response(301)
            self.send_header("Location", "/")
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif self.path == "/chunked":
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in [b"<html><body><h1>Chunked</h1>", b"<p>This body arrived in ", b"several chunks.</p></body></html>"]:
                self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            self.wfile.write(b"0\r\n\r\n")
        elif self.path == "/big":
            line = b"The quick brown fox jumps over the lazy dog. 0123456789\n"
            body = b"<html><body><h1>Big page</h1><pre>" + line * 5400 + b"</pre><p>END OF BIG PAGE</p></body></html>"
            self.send_body(body)
        elif self.path == "/gzip":
            body = gzip.compress(b"<html><body><h1>Gzip</h1><p>This page was gzip-compressed.</p></body></html>")
            self.send_body(body, extra=[("Content-Encoding", "gzip")])
        else:
            body = (
                "<html><head><title>Ochre TLS test</title></head><body>"
                "<h1>Hello over HTTPS</h1>"
                f"<p>Protocol: {proto}</p><p>Cipher: {suite}</p>"
                '<p><a href="/chunked">chunked</a> <a href="/big">big</a> <a href="/gzip">gzip</a></p>'
                "</body></html>"
            ).encode()
            self.send_body(body)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8443)
    ap.add_argument("--cert")
    ap.add_argument("--key")
    ap.add_argument("--tls", default="any", choices=["1.2", "1.3", "any"])
    ap.add_argument("--redirect-to", help="serve plain HTTP that redirects every request here")
    a = ap.parse_args()

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    if a.redirect_to:
        Handler.redirect_to = a.redirect_to
    else:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(a.cert, a.key)
        if a.tls == "1.2":
            ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_2
        elif a.tls == "1.3":
            ctx.minimum_version = ctx.maximum_version = ssl.TLSVersion.TLSv1_3
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    print(f"server: listening on 127.0.0.1:{a.port} ({a.tls if not a.redirect_to else 'http redirect'})", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()

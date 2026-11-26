"""Local HTTPS servers for the Ochre test suite.

Creates a test CA and server certificates in --certs (once), then serves a
small page on 127.0.0.1 (the guest reaches it as 10.0.2.2) from several
servers, one per variant, each on a free port. Prints `<VARIANT>_PORT=<port>`
for each and then `ready`:

  TLS13_PORT       TLS 1.3 only, valid certificate for 10.0.2.2
  TLS12_PORT       TLS 1.2 only, valid certificate
  EXPIRED_PORT     certificate expired yesterday
  WRONGNAME_PORT   certificate for another host name
  SELFSIGNED_PORT  certificate not issued by the test CA

The guest trusts the test CA once `ca.pem` is in /home/certs.
"""
import argparse
import datetime
import http.server
import ipaddress
import os
import socketserver
import ssl
import sys
import threading

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

GUEST_VIEW_OF_HOST = "10.0.2.2"
PAGE = b"<html><body><h1>Ochre TLS test</h1><p>ochre-tls-ok</p></body></html>\n"


def name(cn):
    return x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, cn)])


def write(path, key, cert):
    with open(path + ".key", "wb") as f:
        f.write(key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
    with open(path + ".pem", "wb") as f:
        f.write(cert.public_bytes(serialization.Encoding.PEM))


def make_certs(d):
    now = datetime.datetime.now(datetime.timezone.utc)
    day = datetime.timedelta(days=1)
    ca_key = ec.generate_private_key(ec.SECP256R1())
    ca = (
        x509.CertificateBuilder()
        .subject_name(name("Ochre Test CA"))
        .issuer_name(name("Ochre Test CA"))
        .public_key(ca_key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - day)
        .not_valid_after(now + 3650 * day)
        .add_extension(x509.BasicConstraints(ca=True, path_length=None), critical=True)
        .add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), critical=True)
        .sign(ca_key, hashes.SHA256())
    )
    write(os.path.join(d, "ca"), ca_key, ca)

    def leaf(file, sans, not_before, not_after, issuer_key, issuer):
        key = ec.generate_private_key(ec.SECP256R1())
        alt = [x509.IPAddress(ipaddress.ip_address(s)) if s[0].isdigit() else x509.DNSName(s) for s in sans]
        cert = (
            x509.CertificateBuilder()
            .subject_name(name(sans[0]))
            .issuer_name(issuer.subject if issuer is not None else name(sans[0]))
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(not_before)
            .not_valid_after(not_after)
            .add_extension(x509.SubjectAlternativeName(alt), critical=False)
            .add_extension(x509.ExtendedKeyUsage([x509.oid.ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
            .sign(issuer_key if issuer is not None else key, hashes.SHA256())
        )
        write(os.path.join(d, file), key, cert)

    leaf("good", [GUEST_VIEW_OF_HOST, "localhost"], now - day, now + 365 * day, ca_key, ca)
    leaf("expired", [GUEST_VIEW_OF_HOST], now - 30 * day, now - day, ca_key, ca)
    leaf("wrongname", ["not-this-host.example"], now - day, now + 365 * day, ca_key, ca)
    leaf("selfsigned", [GUEST_VIEW_OF_HOST], now - day, now + 365 * day, None, None)


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        sys.stderr.write("tls_server: " + (fmt % args) + "\n")

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def handle_error(self, request, client_address):
        # Refused handshakes are what several variants are for.
        sys.stderr.write(f"tls_server: connection from {client_address} failed: {sys.exc_info()[1]}\n")


def serve(d, cert, version):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = version or ssl.TLSVersion.TLSv1_2
    ctx.maximum_version = version or ssl.TLSVersion.TLSv1_3
    ctx.load_cert_chain(os.path.join(d, cert + ".pem"), os.path.join(d, cert + ".key"))
    srv = Server(("127.0.0.1", 0), Handler)
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv.server_address[1]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--certs", required=True)
    a = ap.parse_args()
    os.makedirs(a.certs, exist_ok=True)
    if not os.path.exists(os.path.join(a.certs, "selfsigned.pem")):
        make_certs(a.certs)
    for var, cert, version in [
        ("TLS13_PORT", "good", ssl.TLSVersion.TLSv1_3),
        ("TLS12_PORT", "good", ssl.TLSVersion.TLSv1_2),
        ("EXPIRED_PORT", "expired", None),
        ("WRONGNAME_PORT", "wrongname", None),
        ("SELFSIGNED_PORT", "selfsigned", None),
    ]:
        print(f"{var}={serve(a.certs, cert, version)}", flush=True)
    print("ready", flush=True)
    threading.Event().wait()


if __name__ == "__main__":
    main()

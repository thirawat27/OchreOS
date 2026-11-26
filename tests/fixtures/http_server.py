"""Local HTTP server for the Ochre test suite.

Serves on 127.0.0.1 (the guest reaches it as 10.0.2.2) on a free port and
prints `HTTP_PORT=<port>` and then `ready`. Routes:

  /                    a page with a link to /next.html
  /next.html           the page the link leads to
  /gzip                a gzip-compressed page
  /chunked             a body in three chunks
  /chunked-overflow    a chunk size of 2^64-1, then 20 MiB of data (a client
                       must refuse it at once, not wrap its size check and
                       buffer the stream)
  /bad-status          a response without a valid status line
  /redirect            302 to /next.html
"""
import gzip
import http.server
import socketserver
import sys

INDEX = b"""<html><head><title>Ochre test page</title></head>
<body><h1>Ochre test page</h1>
<p>ochre-http-ok</p>
<p><a href="/next.html">Next page</a></p>
</body></html>
"""
NEXT = b"""<html><head><title>Second page</title></head>
<body><h1>Second page</h1><p>ochre-link-followed</p></body></html>
"""


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        sys.stderr.write("http_server: " + (fmt % args) + "\n")

    def page(self, body, ctype="text/html", extra=()):
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/":
            self.page(INDEX)
        elif self.path == "/next.html":
            self.page(NEXT)
        elif self.path == "/gzip":
            self.page(gzip.compress(INDEX), extra=[("Content-Encoding", "gzip")])
        elif self.path == "/chunked":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in (b"ochre-", b"chunked-", b"ok\n"):
                self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            self.wfile.write(b"0\r\n\r\n")
        elif self.path == "/chunked-overflow":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            self.wfile.write(b"5\r\nhello\r\nffffffffffffffff\r\n")
            # Keep sending: a client that let the size wrap its limit check
            # would buffer all of this instead of refusing at once.
            try:
                block = b"x" * 65536
                for _ in range(320):  # 20 MiB, more than any client limit
                    self.wfile.write(block)
            except OSError:
                pass  # the client hung up, as a correct client does
            self.close_connection = True
        elif self.path == "/bad-status":
            self.wfile.write(b"HTTP/1.1 OK-ish\r\n\r\n")
            self.close_connection = True
        elif self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/next.html")
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            self.send_error(404)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def main():
    srv = Server(("127.0.0.1", 0), Handler)
    print(f"HTTP_PORT={srv.server_address[1]}", flush=True)
    print("ready", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()

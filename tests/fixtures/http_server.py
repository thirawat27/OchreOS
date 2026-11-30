"""Local HTTP server for the Ochre test suite.

Serves on 127.0.0.1 (the guest reaches it as 10.0.2.2) on a free port and
prints `HTTP_PORT=<port>`; a UDP echo service (each datagram comes back with
"echo:" in front) prints `UDP_PORT=<port>`; then `ready`. Routes:

  /                    a page with a link to /next.html
  /next.html           the page the link leads to
  /gzip                a gzip-compressed page
  /chunked             a body in three chunks
  /chunked-overflow    a chunk size of 2^64-1, then 20 MiB of data (a client
                       must refuse it at once, not wrap its size check and
                       buffer the stream)
  /bad-status          a response without a valid status line
  /redirect            302 to /next.html
  /styled.html         a page with an inline and a linked style sheet, a PNG,
                       a missing style sheet and an image that is not one
  /style.css           the linked style sheet
  /logo.png            a 16x16 PNG
  /broken.png          bytes that are not an image
  /photo.jpg           a progressive JPEG stored sideways (EXIF orientation 6):
                       48x32 stored, shown 32x48
  /anim.gif            an interlaced GIF with a transparent colour (20x12)
  /js.html             JavaScript: an external script (/app.js), DOM changes,
                       a click handler on a large button, a timer
  /app.js              the external script
  /js-hostile.html     an endless loop, a script that throws, a script after them
  /deep.html           hostile: 20000 nested elements, unclosed tags, a huge
                       selector list and an unterminated CSS string
  /slow.html           a page whose image (/slow.png) answers after 6 s
  /slow.png            /logo.png after 6 s
  /slow                a page that answers after 8 s
  /script-adds.html    a script adds an image (/logo.png) and a style sheet (/style.css)
  /loop-a.html, /loop-b.html  scripts that send the page to each other for ever
  /file.zip            a download (Content-Disposition: attachment; filename="report.zip")
  /evil                a download whose name tries to leave the folder ("../../etc/passwd")
"""
import base64
import gzip
import http.server
import socketserver
import struct
import sys
import time
import threading
import zlib

INDEX = b"""<html><head><title>Ochre test page</title></head>
<body><h1>Ochre test page</h1>
<p>ochre-http-ok</p>
<p><a href="/next.html">Next page</a></p>
</body></html>
"""
NEXT = b"""<html><head><title>Second page</title></head>
<body><h1>Second page</h1><p>ochre-link-followed</p></body></html>
"""

STYLED = b"""<!DOCTYPE html><html><head><title>Styled page</title>
<link rel="stylesheet" href="/style.css">
<link rel="stylesheet" href="/missing.css">
<style>.card { background: #fde7c8; border: 3px solid #c0612b; padding: 12px; }</style>
</head><body>
<h1 class="banner">ochre-styled-ok</h1>
<div class="card"><p>Inside a styled card. <a href="/next.html">Next page</a></p>
<img src="/logo.png" width="64" height="64" alt="logo"> <img src="/broken.png" alt="broken">
<img src="/photo.jpg" alt="photo"> <img src="/anim.gif" width="60" height="36" alt="gif">
<img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAYAAAAGCAIAAABvrngfAAAAFElEQVR4nGOskFvAgAqYGDAANYUAipYBQsHp7qoAAAAASUVORK5CYII=" width="24" height="24" alt="inline"></div>
<ul><li>one</li><li>two</li></ul>
<p style="color: #2e7d32; font-weight: bold">Inline style</p>
</body></html>
"""
STYLE_CSS = b"""body { background: #eef4ff; margin: 20px; }
.banner { background: #1f4fa0; color: white; padding: 10px 16px; }
"""


def png(w, h):
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)
    rows = b"".join(
        b"\x00" + b"".join(bytes((200, 40 + 12 * x, 30, 255)) for x in range(w)) for _ in range(h)
    )
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


LOGO = png(16, 16)
JS_PAGE = b"""<!DOCTYPE html><html><head><title>JS page</title><script src="/app.js"></script></head>
<body style="margin: 0">
<button id="b" style="display: block; width: 400px; height: 120px; font-size: 24px">Click me</button>
<h1 id="h">waiting</h1><p id="out">not clicked</p><ul id="list"></ul>
<script>
  document.getElementById('h').textContent = 'ochre-js-ok ' + [1, 2, 3].map(x => x * 2).join('-');
  document.getElementById('b').addEventListener('click', e => {
    document.getElementById('out').textContent = 'clicked at ' + e.clientX;
    document.body.style.background = '#d8f5d0';
    console.log('ochre-js-click');
  });
  setTimeout(() => { document.title = 'Timer fired'; console.log('ochre-js-timer'); }, 300);
  for (const n of ['alpha', 'beta']) {
    const li = document.createElement('li');
    li.textContent = n;
    document.getElementById('list').appendChild(li);
  }
  console.log('ochre-js-ran', navigator.userAgent.includes('Ochre'), window.fromApp);
</script></body></html>
"""
APP_JS = b"window.fromApp = 'app-loaded'; console.log('ochre-js-external');\n"
JS_HOSTILE = b"""<!DOCTYPE html><html><body><p id="p">before</p>
<script>while (true) {}</script>
<script>throw new TypeError('ochre-js-thrown')</script>
<script>function r() { return r() } try { r() } catch (e) { console.log('ochre-js-recursion', e.name) }</script>
<script>document.getElementById('p').textContent = 'after'; console.log('ochre-js-survived')</script>
</body></html>
"""
# Made with Pillow (see the route list): fixed bytes, so the server needs no imaging library.
PHOTO = base64.b64decode("/9j/4AAQSkZJRgABAQAAAQABAAD/4QAiRXhpZgAATU0AKgAAAAgAAQESAAMAAAABAAYAAAAAAAD/2wBDAAUDBAQEAwUEBAQFBQUGBwwIBwcHBw8LCwkMEQ8SEhEPERETFhwXExQaFRERGCEYGh0dHx8fExciJCIeJBweHx7/2wBDAQUFBQcGBw4ICA4eFBEUHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh7/wgARCAAgADADASIAAhEBAxEB/8QAGgAAAgMBAQAAAAAAAAAAAAAABQYBAgMABP/EABgBAAMBAQAAAAAAAAAAAAAAAAMEBQAG/9oADAMBAAIQAxAAAAHErzRLyOGc0m8C05Xbba2hCK8sP1JJwNcFleZae//EAB0QAAEFAAMBAAAAAAAAAAAAAAQAAQUQFAMVNBH/2gAIAQEAAQUCAE1LqEcDm4rganPI9MoGpzyPTIAvKu3Rx2niXyv/xAAgEQAABQQDAQAAAAAAAAAAAAACAwQFEQABEyEGMVGB/9oACAEDAQE/AW9vTnJwjGHf32rtVj12ArVomnXjwUpOYkUx3NN7gnJThAMW/vtWdgp1+cvYYi9O/ICjyMJFu+6//8QAIBEAAAYBBQEAAAAAAAAAAAAAAQIDBAURABITQVFh8P/aAAgBAgEBPwGcnHzV8dJI9FCuA6DzImUUPH7642axDGcoKymg4ZOQb50+OqkSyjXIdB7kXFKljthYKNd/VjKMOmprU4z/xAAkEAAABAMJAQAAAAAAAAAAAAABAhESACDBAxATIzI0QXKBov/aAAgBAQAGPwI+YxqcLG4+IA+K5RTTJbeVuL3oMlt5W4vegyHy3uTlI2/3AEwmoK6pP//EACEQAAEDAgcBAAAAAAAAAAAAAGEAEBEBQSAhUaHR8PEx/9oACAEBAAE/IeUKmSF09IGryWqQ001wdsaK7NXZ+2NH22tcIVEgrp4RNXmtUFoN/9oADAMBAAIAAwAAABCPTotub//EABwRAQACAwEBAQAAAAAAAAAAAAERMQAhQVFhcf/aAAgBAwEBPxCegplkUjjFYKrydsHXduwD3FKBRCf0gK8ebnI6AmSFaeEVl8oaIY1MTGxB+13FSPZIg8De3rQVLX//xAAfEQEAAQMEAwAAAAAAAAAAAAABEQAhMUFRcaGRsfD/2gAIAQIBAT8QwXwJcs3U5XWhs6BYJ2LAdVEMLhPTM+eqwXwYcE2Q5HSg0aQuPEyS96NsbA1d+Puf/8QAHxAAAgIABwEAAAAAAAAAAAAAAREQQQAgIVGx8PEx/9oACAEBAAE/EO2ANiXKBpNaVkbb1GssoohHsgh1V8yFEAhqMCWcO2ANzfCBpNbVASTxggEI41rj/9k=")
ANIM = base64.b64decode("R0lGODlhFAAMAIEAAAAAAACgUP///wAAACH5BAEAAAAALAAAAAAUAAwAAAg6AAEIHEiwoMGDCA8KCMCwocOGBgMIWPjwYUSGEytCLPgwY8WLHSluJKgRo0iQJTOiLCkxocuXMAEEBAA7")
DEEP = (b"<!DOCTYPE html><title>Deep page</title><style>"
        + b",".join(b"div.c%d > span" % i for i in range(5000)) + b"{color:red}"
        + b" body { margin: 0 } p { color: blue; background: url(\"x"
        + b"</style><p>ochre-deep-top</p>"
        + b"<div><span><b><i>" * 5000 + b"ochre-deep-inner" + b"<table><tr><td>" * 300
        + b"<li><ul><li>" * 500)


SLOW_PAGE = b"""<!DOCTYPE html><title>Slow image</title><h1>ochre-slow-text</h1>
<p>The text shows before the picture arrives.</p><img src="/slow.png" alt="slow"></body></html>
"""
LATE_PAGE = b"<!DOCTYPE html><title>Late</title><p>ochre-late-page</p>"
SCRIPT_ADDS = b"""<!DOCTYPE html><title>Script adds</title><p>ochre-script-adds</p>
<script>var i = document.createElement('img'); i.src = '/logo.png'; document.body.appendChild(i);
var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/style.css'; document.head.appendChild(l);</script>
"""
LOOP_A = b"<!DOCTYPE html><title>A</title><script>location.href = '/loop-b.html'</script>"
LOOP_B = b"<!DOCTYPE html><title>B</title><script>location.href = '/loop-a.html'</script>"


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
        elif self.path == "/styled.html":
            self.page(STYLED)
        elif self.path == "/style.css":
            self.page(STYLE_CSS, ctype="text/css")
        elif self.path == "/logo.png":
            self.page(LOGO, ctype="image/png")
        elif self.path == "/deep.html":
            self.page(DEEP)
        elif self.path == "/js.html":
            self.page(JS_PAGE)
        elif self.path == "/app.js":
            self.page(APP_JS, ctype="text/javascript")
        elif self.path == "/js-hostile.html":
            self.page(JS_HOSTILE)
        elif self.path == "/photo.jpg":
            self.page(PHOTO, ctype="image/jpeg")
        elif self.path == "/anim.gif":
            self.page(ANIM, ctype="image/gif")
        elif self.path == "/slow.html":
            self.page(SLOW_PAGE)
        elif self.path == "/slow.png":
            time.sleep(6)
            self.page(LOGO, ctype="image/png")
        elif self.path == "/slow":
            time.sleep(8)
            self.page(LATE_PAGE)
        elif self.path == "/script-adds.html":
            self.page(SCRIPT_ADDS)
        elif self.path == "/loop-a.html":
            self.page(LOOP_A)
        elif self.path == "/loop-b.html":
            self.page(LOOP_B)
        elif self.path == "/file.zip":
            self.page(b"PK\x05\x06" + b"\0" * 18, ctype="application/zip", extra=[("Content-Disposition", 'attachment; filename="report.zip"')])
        elif self.path == "/evil":
            self.page(b"ochre-evil-download", ctype="application/octet-stream", extra=[("Content-Disposition", 'attachment; filename="../../etc/passwd"')])
        elif self.path == "/broken.png":
            self.page(b"this is not a png", ctype="image/png")
        else:
            self.send_error(404)


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        sock.sendto(b"echo:" + data, self.client_address)


def main():
    srv = Server(("127.0.0.1", 0), Handler)
    udp = socketserver.ThreadingUDPServer(("127.0.0.1", 0), Echo)
    threading.Thread(target=udp.serve_forever, daemon=True).start()
    print(f"HTTP_PORT={srv.server_address[1]}", flush=True)
    print(f"UDP_PORT={udp.server_address[1]}", flush=True)
    print("ready", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()

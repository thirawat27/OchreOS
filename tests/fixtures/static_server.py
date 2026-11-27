"""Static file server for the Ochre test suite (package repositories).

Serves the folder given as the first argument on 127.0.0.1 (the guest
reaches it as 10.0.2.2) on a free port, prints `HTTP_PORT=<port>` and then
`ready`.
"""
import functools
import http.server
import socketserver
import sys


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write("static_server: " + (fmt % args) + "\n")


def main():
    root = sys.argv[1]
    handler = functools.partial(Handler, directory=root)
    socketserver.ThreadingTCPServer.allow_reuse_address = True
    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), handler) as srv:
        print(f"HTTP_PORT={srv.server_address[1]}", flush=True)
        print("ready", flush=True)
        srv.serve_forever()


if __name__ == "__main__":
    main()

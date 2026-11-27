"""Connect N times to 127.0.0.1:PORT (a server in the guest, reached through a
forwarded port), send `ping-<i>` and expect `echo: ping-<i>` back.

Usage: tcp_echo_client.py PORT N
Exits non-zero (failing the case's `host` step) on a wrong or missing answer.
"""
import socket
import sys


def main():
    port, n = int(sys.argv[1]), int(sys.argv[2])
    for i in range(1, n + 1):
        with socket.create_connection(("127.0.0.1", port), timeout=20) as c:
            c.sendall(b"ping-%d\n" % i)
            got = b""
            while not got.endswith(b"\n"):
                part = c.recv(64)
                if not part:
                    break
                got += part
            want = b"echo: ping-%d\n" % i
            if got != want:
                sys.exit("connection %d: got %r, want %r" % (i, got, want))
            print("connection %d answered" % i)


if __name__ == "__main__":
    main()

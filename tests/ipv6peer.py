#!/usr/bin/env python3
"""A tiny IPv6 network for testing Ochre's IPv6 stack without host IPv6.

QEMU's user networking can only reach the host over IPv6 if the host has
IPv6 itself. This script instead speaks raw Ethernet frames with the guest
through QEMU's `dgram` network backend and plays a whole IPv6 link:

  * router: answers router solicitations (and sends a few unsolicited
    advertisements) for the prefix fd00:6f63::/64, so the guest configures
    an address with SLAAC;
  * neighbour discovery for its addresses fe80::1 and fd00:6f63::1;
  * ICMPv6 echo (ping6 fd00:6f63::1);
  * a minimal TCP server on port 80 that answers any HTTP request;
  * IPv4 only for DNS: ARP for 10.0.2.x and a resolver at 10.0.2.3 that
    knows `v6only.test` (AAAA fd00:6f63::1, no A record).

Each event is printed, so the log shows what the guest did. Run it, then
QEMU with
  OCHRE_NETDEV=dgram,local.type=inet,local.host=127.0.0.1,local.port=5550,remote.type=inet,remote.host=127.0.0.1,remote.port=5551
(see tests/ipv6-peer.txt). Standard library only; lossless local link, so
there are no retransmissions.
"""

import socket
import struct
import sys

GUEST_PORT = 5550  # QEMU's local end
PEER_PORT = 5551

MAC = bytes.fromhex("525400aabb01")
def ip6(s):
    """Parse an IPv6 address without needing IPv6 support in the kernel."""
    head, _, tail = s.partition("::")
    h = [int(x, 16) for x in head.split(":") if x]
    t = [int(x, 16) for x in tail.split(":") if x]
    words = h + [0] * (8 - len(h) - len(t)) + t
    return struct.pack("!8H", *words)


def fmt6(b):
    return ":".join("%x" % w for w in struct.unpack("!8H", b))


LL = ip6("fe80::1")
PREFIX = ip6("fd00:6f63::")
GLOBAL = ip6("fd00:6f63::1")
ALL_NODES = ip6("ff02::1")
DNS4 = bytes([10, 0, 2, 3])
V6ONLY = "v6only.test"


def csum(data):
    if len(data) % 2:
        data += b"\0"
    s = sum(struct.unpack("!%dH" % (len(data) // 2), data))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return (~s) & 0xFFFF


def pseudo6(src, dst, nh, payload):
    return src + dst + struct.pack("!I3xB", len(payload), nh) + payload


def eth(dst, ethertype, payload):
    return dst + MAC + struct.pack("!H", ethertype) + payload


def ipv6_packet(src, dst, nh, payload, hop=64):
    return struct.pack("!IHBB", 6 << 28, len(payload), nh, hop) + src + dst + payload


def icmp6(src, dst, typ, code, body, hop=255):
    msg = struct.pack("!BBH", typ, code, 0) + body
    c = csum(pseudo6(src, dst, 58, msg))
    msg = msg[:2] + struct.pack("!H", c) + msg[4:]
    return ipv6_packet(src, dst, 58, msg, hop)


def mcast_mac(addr):
    return b"\x33\x33" + addr[12:]


class Peer:
    def __init__(self):
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.bind(("127.0.0.1", PEER_PORT))
        self.sock.settimeout(2.0)
        self.guest = ("127.0.0.1", GUEST_PORT)
        self.neigh = {}  # IPv6 address -> MAC
        self.tcp = {}  # (addr, port) -> state dict
        self.ras = 0

    def send(self, frame):
        self.sock.sendto(frame, self.guest)

    def send6(self, dst, pkt):
        mac = mcast_mac(dst) if dst[0] == 0xFF else self.neigh.get(dst)
        if mac is None:
            print("no neighbour entry for", fmt6(dst))
            return
        self.send(eth(mac, 0x86DD, pkt))

    def router_advert(self, dst):
        # Cur hop limit 64, flags 0, router lifetime 1800 s, reachable/retrans 0.
        body = struct.pack("!BBHII", 64, 0, 1800, 0, 0)
        body += struct.pack("!BB", 1, 1) + MAC  # source link-layer address
        # Prefix information: /64, on-link + autonomous, lifetimes 1 day / 12 h.
        body += struct.pack("!BBBBIII", 3, 4, 64, 0xC0, 86400, 43200, 0) + PREFIX
        self.send6(dst, icmp6(LL, dst, 134, 0, body))
        print("RA sent to", fmt6(dst), "prefix fd00:6f63::/64")

    def run(self):
        print("ipv6peer: listening on 127.0.0.1:%d" % PEER_PORT, flush=True)
        while True:
            try:
                frame, addr = self.sock.recvfrom(65536)
            except socket.timeout:
                if self.ras < 3:
                    self.ras += 1
                    self.router_advert(ALL_NODES)
                continue
            self.guest = addr
            try:
                self.frame(frame)
            except (struct.error, IndexError, ValueError) as e:
                print("malformed frame:", e)
            sys.stdout.flush()

    def frame(self, f):
        src_mac, ethertype = f[6:12], struct.unpack("!H", f[12:14])[0]
        p = f[14:]
        if ethertype == 0x0806:
            self.arp(p, src_mac)
        elif ethertype == 0x0800:
            self.ipv4(p, src_mac)
        elif ethertype == 0x86DD:
            nh, hop = p[6], p[7]
            plen = struct.unpack("!H", p[4:6])[0]
            src, dst, payload = p[8:24], p[24:40], p[40 : 40 + plen]
            if src != bytes(16):
                self.neigh[src] = src_mac
            if nh == 58:
                self.icmpv6(src, dst, payload, src_mac)
            elif nh == 6:
                self.tcp_in(src, dst, payload)

    # ---- IPv6 -------------------------------------------------------------------

    def icmpv6(self, src, dst, m, src_mac):
        typ = m[0]
        if csum(pseudo6(src, dst, 58, m)) != 0:
            print("ICMPv6 bad checksum")
            return
        if typ == 133:
            print("RS from", fmt6(src))
            self.router_advert(ALL_NODES)
        elif typ == 135:
            target = m[8:24]
            if target in (LL, GLOBAL):
                body = struct.pack("!I", 0x60000000) + target + struct.pack("!BB", 2, 1) + MAC
                reply_to = src if src != bytes(16) else ALL_NODES
                self.send6(reply_to, icmp6(target, reply_to, 136, 0, body))
                print("NS for", fmt6(target), "from", fmt6(src), "-> NA")
        elif typ == 136:
            print("NA from", fmt6(src), "for", fmt6(m[8:24]))
        elif typ == 128 and dst in (LL, GLOBAL):
            ident, seq = struct.unpack("!HH", m[4:8])
            print("ECHO request from", fmt6(src), "id", ident, "seq", seq)
            self.send6(src, icmp6(dst, src, 129, 0, m[4:], hop=64))

    def tcp_out(self, c, flags, data=b"", opts=b""):
        hdr_len = 20 + len(opts)
        seg = struct.pack("!HHIIBBHHH", 80, c["port"], c["snd"], c["rcv"], (hdr_len // 4) << 4, flags, 65535, 0, 0) + opts + data
        ck = csum(pseudo6(c["local"], c["addr"], 6, seg))
        seg = seg[:16] + struct.pack("!H", ck) + seg[18:]
        self.send6(c["addr"], ipv6_packet(c["local"], c["addr"], 6, seg))
        c["snd"] = (c["snd"] + len(data) + (1 if flags & 0x03 else 0)) & 0xFFFFFFFF

    def tcp_in(self, src, dst, seg):
        if csum(pseudo6(src, dst, 6, seg)) != 0:
            print("TCP bad checksum")
            return
        sport, dport, seq, ack, off, flags = struct.unpack("!HHIIBB", seg[:14])
        data = seg[(off >> 4) * 4 :]
        key = (src, sport)
        SYN, ACK, FIN, RST, PSH = 0x02, 0x10, 0x01, 0x04, 0x08
        if flags & RST:
            self.tcp.pop(key, None)
            return
        if flags & SYN:
            if dport != 80:
                c = {"addr": src, "port": sport, "local": dst, "snd": 0, "rcv": (seq + 1) & 0xFFFFFFFF}
                self.tcp_out(c, RST | ACK)
                return
            c = {"addr": src, "port": sport, "local": dst, "snd": 0x6F630000, "rcv": (seq + 1) & 0xFFFFFFFF, "req": b"", "done": False}
            self.tcp[key] = c
            print("TCP SYN from [%s]:%d" % (fmt6(src), sport))
            self.tcp_out(c, SYN | ACK, opts=struct.pack("!BBH", 2, 4, 1220))
            return
        c = self.tcp.get(key)
        if c is None:
            return
        if data and seq == c["rcv"]:
            c["rcv"] = (c["rcv"] + len(data)) & 0xFFFFFFFF
            c["req"] += data
            self.tcp_out(c, ACK)
        elif data:
            self.tcp_out(c, ACK)  # duplicate: re-acknowledge
        if b"\r\n\r\n" in c["req"] and not c["done"]:
            c["done"] = True
            line = c["req"].split(b"\r\n", 1)[0].decode("latin-1")
            print("HTTP request:", line)
            body = "".join("line %03d of a longer page, to need several TCP segments\n" % i for i in range(40))
            body += "Hello over IPv6!\nYou are [%s]:%d\nYou asked: %s\n" % (fmt6(src), sport, line)
            resp = ("HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(body)).encode() + body.encode()
            for i in range(0, len(resp), 1200):
                self.tcp_out(c, ACK | PSH, resp[i : i + 1200])
            self.tcp_out(c, FIN | ACK)
            print("HTTP response sent: %d bytes" % len(resp))
        if flags & FIN:
            c["rcv"] = (seq + len(data) + 1) & 0xFFFFFFFF
            self.tcp_out(c, ACK)
            print("TCP FIN from [%s]:%d, connection closed" % (fmt6(src), sport))
            self.tcp.pop(key, None)

    # ---- IPv4 (ARP + DNS only) ------------------------------------------------------

    def arp(self, p, src_mac):
        op = struct.unpack("!H", p[6:8])[0]
        spa, tpa = p[14:18], p[24:28]
        if op == 1 and tpa[:3] == bytes([10, 0, 2]) and tpa != spa:
            reply = struct.pack("!HHBBH", 1, 0x0800, 6, 4, 2) + MAC + tpa + src_mac + spa
            self.send(eth(src_mac, 0x0806, reply))

    def ipv4(self, p, src_mac):
        ihl = (p[0] & 15) * 4
        proto, src, dst = p[9], p[12:16], p[16:20]
        if proto != 17 or dst != DNS4:
            return
        u = p[ihl:]
        sport, dport = struct.unpack("!HH", u[:4])
        if dport != 53:
            return
        q = u[8:]
        txid, = struct.unpack("!H", q[:2])
        # Question: name labels, type, class.
        i, labels = 12, []
        while q[i]:
            labels.append(q[i + 1 : i + 1 + q[i]].decode("latin-1"))
            i += 1 + q[i]
        qtype = struct.unpack("!H", q[i + 1 : i + 3])[0]
        question = q[12 : i + 5]
        name = ".".join(labels).lower()
        answers = b""
        rcode = 3  # NXDOMAIN
        if name == V6ONLY:
            rcode = 0
            if qtype == 28:
                answers = struct.pack("!HHHIH", 0xC00C, 28, 1, 60, 16) + GLOBAL
        print("DNS %s %s -> %s" % ({1: "A", 28: "AAAA"}.get(qtype, qtype), name, "fd00:6f63::1" if answers else ("no record" if rcode == 0 else "NXDOMAIN")))
        resp = struct.pack("!HHHHHH", txid, 0x8180 | rcode, 1, 1 if answers else 0, 0, 0) + question + answers
        udp = struct.pack("!HHHH", 53, sport, 8 + len(resp), 0) + resp
        ck = csum(DNS4 + src + struct.pack("!BBH", 0, 17, len(udp)) + udp) or 0xFFFF
        udp = udp[:6] + struct.pack("!H", ck) + udp[8:]
        ip = struct.pack("!BBHHHBBH", 0x45, 0, 20 + len(udp), 0, 0, 64, 17, 0) + DNS4 + src
        ip = ip[:10] + struct.pack("!H", csum(ip)) + ip[12:]
        self.send(eth(src_mac, 0x0800, ip + udp))


if __name__ == "__main__":
    Peer().run()

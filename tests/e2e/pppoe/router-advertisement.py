#!/usr/bin/env python3
"""Solicit a LAN RA and check that dnsmasq advertises only current prefixes."""

import ipaddress
import socket
import struct
import sys
import time


def prefixes(options):
    while len(options) >= 2:
        kind, units = options[:2]
        length = units * 8
        if not length or len(options) < length:
            raise ValueError("malformed RA option")
        if kind == 3 and length == 32:
            bits, flags, valid, preferred = struct.unpack_from("!BBII", options, 2)
            if flags & 0x40 and valid > 0 and preferred > 0:
                yield ipaddress.IPv6Network((options[16:32], bits))
        options = options[length:]


required, withdrawn = (ipaddress.IPv6Network(f"{prefix}::/64") for prefix in sys.argv[1:])
with socket.socket(socket.AF_INET6, socket.SOCK_RAW, socket.IPPROTO_ICMPV6) as conn:
    index = socket.if_nametoindex("eth0")
    conn.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_MULTICAST_HOPS, 255)
    conn.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, b"eth0\x00")
    conn.sendto(b"\x85\x00\x00\x00\x00\x00\x00\x00", ("ff02::2", 0, 0, index))
    end = time.monotonic() + 5
    while time.monotonic() < end:
        conn.settimeout(max(0.01, end - time.monotonic()))
        try:
            packet, sender = conn.recvfrom(4096)
        except TimeoutError:
            break
        if len(packet) < 16 or packet[0] != 134 or not ipaddress.IPv6Address(sender[0]).is_link_local:
            continue
        lifetime, = struct.unpack_from("!H", packet, 6)
        advertised = set(prefixes(packet[16:]))
        if lifetime and required in advertised and withdrawn not in advertised:
            print(f"RA from {sender[0]} lifetime={lifetime} prefixes={sorted(advertised)}")
            sys.exit(0)
sys.exit(1)

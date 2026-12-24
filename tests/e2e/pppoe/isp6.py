#!/usr/bin/env python3
"""Deterministic ISP DHCPv6 server and IPv6 router for the isolated PPP test."""

import ipaddress
import select
import socket
import struct
import sys
import time
from pathlib import Path


def option(code, value):
    return struct.pack("!HH", code, len(value)) + value


def options(packet):
    while len(packet) >= 4:
        code, size = struct.unpack_from("!HH", packet)
        if len(packet) < size + 4:
            return
        yield code, packet[4 : 4 + size]
        packet = packet[4 + size :]


def reply(packet, delegated_prefix, previous_prefix):
    # SOLICIT, REQUEST, RENEW, REBIND and RELEASE. Keep the client's IAIDs.
    if len(packet) < 4 or packet[0] not in (1, 3, 5, 6, 8):
        return None
    request = list(options(packet[4:]))
    client_id = next((value for code, value in request if code == 1), None)
    if not client_id:
        return None
    server_id = bytes.fromhex("00030001020000000260")
    result = bytes([2 if packet[0] == 1 else 7]) + packet[1:4]
    result += option(1, client_id) + option(2, server_id)
    if packet[0] == 8:
        return result + option(13, b"\0\0")
    for code, value in request:
        if code not in (3, 25) or len(value) < 12:
            continue
        lease = value[:4] + struct.pack("!II", 6, 9)
        if code == 3 or delegated_prefix is None:
            lease += option(13, struct.pack("!H", 6))
        else:
            if previous_prefix and previous_prefix != delegated_prefix:
                lease += option(
                    26, struct.pack("!IIB", 0, 0, previous_prefix.prefixlen)
                    + previous_prefix.network_address.packed
                )
            lease += option(
                26, struct.pack("!IIB", 18, 24, delegated_prefix.prefixlen)
                + delegated_prefix.network_address.packed
            )
        result += option(code, lease)
    return result


def bound_sockets(interface, index, link_local):
    dhcp = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
    ra = socket.socket(socket.AF_INET6, socket.SOCK_RAW, socket.IPPROTO_ICMPV6)
    for connection in (dhcp, ra):
        connection.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, interface.encode() + b"\0")
    dhcp.bind(("::", 547))
    all_relays = ipaddress.IPv6Address("ff02::1:2").packed
    dhcp.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_JOIN_GROUP, all_relays + struct.pack("@I", index))
    ra.bind((link_local, 0, 0, index))
    ra.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_MULTICAST_HOPS, 255)
    return dhcp, ra


def addresses(interface):
    try:
        index = socket.if_nametoindex(interface)
    except OSError:
        return None
    for line in Path("/proc/net/if_inet6").read_text().splitlines():
        address, _, _, scope, flags, name = line.split()
        if name == interface and scope == "20" and not int(flags, 16) & 0x40:
            return index, str(ipaddress.IPv6Address(int(address, 16)))
    return None


def serve(interface, prefix_file):
    # Unmanaged WAN RA remains available even when DHCPv6 responses stop.
    advertisement = struct.pack("!BBHBBHII", 134, 0, 0, 64, 0, 90, 0, 0)
    advertisement += struct.pack(
        "!BBBBIII16s", 3, 4, 64, 0xC0, 120, 90, 0,
        ipaddress.IPv6Address("2001:db8:490:feed::").packed,
    )
    current = previous_prefix = last_prefix = None
    dhcp = ra = None
    next_ra = 0
    while True:
        active = addresses(interface)
        if active != current:
            if dhcp:
                dhcp.close()
                ra.close()
                dhcp = ra = None
            if active:
                try:
                    dhcp, ra = bound_sockets(interface, *active)
                except OSError:
                    time.sleep(0.25)
                    continue
                print(f"Serving {interface} at {active[1]}", flush=True)
            current = active
        if dhcp is None:
            time.sleep(0.25)
            continue
        if time.monotonic() >= next_ra:
            try:
                ra.sendto(advertisement, ("ff02::1", 0, 0, current[0]))
            except OSError:
                time.sleep(0.25)
                continue
            next_ra = time.monotonic() + 2
        if not select.select([dhcp], [], [], 0.25)[0]:
            continue
        packet, peer = dhcp.recvfrom(8192)
        mode = prefix_file.read_text().strip()
        request = ",".join(str(code) for code, _ in options(packet[4:]))
        print(f"DHCPv6 type={packet[0]} options={request} offer={mode}", flush=True)
        if mode in ("silent60", "silent64"):
            continue
        prefix = None if mode == "none" else ipaddress.IPv6Network(mode)
        if prefix != last_prefix:
            previous_prefix, last_prefix = last_prefix, prefix
        response = reply(packet, prefix, previous_prefix)
        if response:
            dhcp.sendto(response, peer)


if __name__ == "__main__":
    serve(sys.argv[1], Path(sys.argv[2]))

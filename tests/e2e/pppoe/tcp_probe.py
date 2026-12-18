#!/usr/bin/env python3
"""Send one TCP probe with a known MSS on the isolated test network."""

import ipaddress
import socket
import struct
import sys


def checksum(data):
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


source, destination = map(ipaddress.ip_address, sys.argv[1:3])
source_port = int(sys.argv[3])
flags = {"syn": 0x02, "synack": 0x12}[sys.argv[4]]
protocol = socket.IPPROTO_TCP
segment = bytearray(struct.pack("!HHIIBBHHHBBH", source_port, 54626, 1, 0, 6 << 4,
                                flags, 8192, 0, 0, 2, 4, 1460))
if source.version == 4:
    pseudo_header = struct.pack("!4s4sBBH", source.packed, destination.packed, 0,
                                protocol, len(segment))
    family = socket.AF_INET
else:
    pseudo_header = struct.pack("!16s16sI3xB", source.packed, destination.packed,
                                len(segment), protocol)
    family = socket.AF_INET6
struct.pack_into("!H", segment, 16, checksum(pseudo_header + segment))
with socket.socket(family, socket.SOCK_RAW, protocol) as probe:
    probe.bind((str(source), 0))
    probe.sendto(segment, (str(destination), 0))

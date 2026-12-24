#!/usr/bin/env python3
"""Listen on selected IPv6 TCP ports in a simulated WAN or LAN."""

import selectors
import socket
import sys

with selectors.DefaultSelector() as selector:
    for address in sys.argv[1:]:
        protocol, port = address.split(":", 1)
        kind = socket.SOCK_STREAM if protocol == "tcp" else socket.SOCK_DGRAM
        listener = socket.socket(socket.AF_INET6, kind)
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("::", int(port)))
        if protocol == "tcp":
            listener.listen()
        selector.register(listener, selectors.EVENT_READ)
    while True:
        for key, _ in selector.select():
            if key.fileobj.type == socket.SOCK_DGRAM:
                _, peer = key.fileobj.recvfrom(64)
                key.fileobj.sendto(b"dotm IPv6 test\n", peer)
            else:
                conn, _ = key.fileobj.accept()
                with conn:
                    conn.sendall(b"dotm IPv6 test\n")

"""Synthetic upstream DNS and SOCKS services on isolated Arch guests."""

import ipaddress
from pathlib import Path
import socket
import socketserver
import struct
import sys
import threading
import time


def dns_response(message, address):
    if len(message) < 17 or message[4:6] != b"\x00\x01":
        return None
    position = 12
    labels = []
    while position < len(message) and message[position]:
        end = position + 1 + message[position]
        labels.append(message[position + 1:end].decode("ascii", errors="replace"))
        position = end
    end = position + 5
    if end > len(message):
        return None
    question = message[12:end]
    print(f"dns {'.'.join(labels)}", flush=True)
    if question[-4:] != b"\x00\x01\x00\x01":
        return message[:2] + b"\x81\x80\x00\x01" + bytes(6) + question
    answer = struct.pack("!HHHIH4s", 0xC00C, 1, 1, 0, 4, address)
    return message[:2] + b"\x81\x80\x00\x01\x00\x01" + bytes(4) + question + answer


class DNSDatagram(socketserver.BaseRequestHandler):
    def handle(self):
        request, sock = self.request
        answer = dns_response(request, self.server.answer)
        if answer:
            sock.sendto(answer, self.client_address)


def reply_stream(reader, writer, address):
    size = reader.read(2)
    if len(size) != 2:
        return
    answer = dns_response(reader.read(int.from_bytes(size, "big")), address)
    if answer:
        writer.write(len(answer).to_bytes(2, "big") + answer)


class DNSStream(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        reply_stream(self.rfile, self.wfile, self.server.answer)


class NatEcho(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(4)
        request = self.rfile.readline()
        if request.startswith(b"GET /source "):
            body = self.client_address[0].encode("ascii")
            self.wfile.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: "
                             + str(len(body)).encode("ascii") + b"\r\n\r\n" + body)


class SocksDNS(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(6)
        hello = self.rfile.read(2)
        if len(hello) != 2 or hello[0] != 5 or 0 not in self.rfile.read(hello[1]):
            return
        self.wfile.write(b"\x05\x00")
        if self.rfile.read(4) != b"\x05\x01\x00\x01":
            return
        endpoint = self.rfile.read(6)
        if endpoint != self.server.upstream:
            self.wfile.write(b"\x05\x04\x00\x01" + bytes(6))
            return
        self.wfile.write(b"\x05\x00\x00\x01" + bytes(6))
        if self.server.blackhole.exists():
            time.sleep(5)
            return
        reply_stream(self.rfile, self.wfile, self.server.answer)


class StreamServer(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


class DatagramServer(socketserver.ThreadingUDPServer):
    allow_reuse_address = True
    daemon_threads = True


def serve(*servers):
    for server in servers:
        threading.Thread(target=server.serve_forever, daemon=True).start()
    threading.Event().wait()


def check_existing_flows(marker):
    """RFC 7766 TCP framing and one UDP socket, reused across rule removal."""
    endpoint = ("10.73.0.1", 53)
    tcp = socket.create_connection(endpoint, timeout=2)
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    udp.settimeout(2)
    udp.connect(endpoint)
    reader = tcp.makefile("rb")
    for index, phase in enumerate(("before", "after"), 1):
        labels = [phase, marker.name, "exercise", "proxy", "test"]
        query = (struct.pack("!HHHHHH", index, 0x100, 1, 0, 0, 0)
                 + b"".join(bytes([len(label)]) + label.encode("ascii") for label in labels)
                 + b"\x00\x00\x01\x00\x01")
        udp.sendall(query)
        udp_answer = udp.recv(4096)
        tcp.sendall(len(query).to_bytes(2, "big") + query)
        tcp_answer = reader.read(int.from_bytes(reader.read(2), "big"))
        for transport, answer in (("UDP", udp_answer), ("TCP", tcp_answer)):
            assert answer[:2] == index.to_bytes(2, "big") and answer[6:8] == b"\x00\x01", (transport, phase)
            assert answer[-4:] == socket.inet_aton("192.0.2.99"), (transport, phase, answer)
            print(f"{transport} {phase}: proxied", flush=True)
        if phase == "before":
            marker.with_suffix(".ready").touch()
            end = time.monotonic() + 4
            while not marker.with_suffix(".resume").exists():
                if time.monotonic() >= end:
                    raise TimeoutError("test did not withdraw the redirect")
                time.sleep(0.02)
    tcp.close()
    udp.close()


match sys.argv[1:]:
    case ["isp"]:
        servers = []
        for address, answer in [("192.0.2.53", "192.0.2.101"), ("192.0.2.54", "192.0.2.102")]:
            for kind, handler in [(StreamServer, DNSStream), (DatagramServer, DNSDatagram)]:
                server = kind((address, 53), handler)
                server.answer = ipaddress.ip_address(answer).packed
                servers.append(server)
        servers.append(StreamServer(("192.0.2.55", 18088), NatEcho))
        serve(*servers)
    case ["proxy", address, blackhole]:
        server = StreamServer((address, 18087), SocksDNS)
        server.blackhole = Path(blackhole)
        server.upstream = socket.inet_aton("198.51.100.61") + (15354).to_bytes(2, "big")
        server.answer = ipaddress.ip_address("192.0.2.99").packed
        serve(server)
    case ["connections", marker]:
        check_existing_flows(Path(marker))
    case _:
        sys.exit("Expected isp, proxy ADDRESS BLACKHOLE, or connections MARKER")

#!/usr/bin/env python3
"""Record both directions of every X11 connection through one listening socket.

The UAT runs unmodified Xlib clients (GTK3 opens more than one connection:
its own, at-spi's, and input-method lookups) through this proxy and keeps the
log as wire evidence: every client request as (opcode, data, length) and every
server packet as reply, error, or event with its sequence number.  Extension
majors are resolved from the QueryExtension replies the server sends on the
same connection, so no assumption about assignment order is baked in.

usage: xwire.py --listen PATH --connect PATH --log PATH
"""
import argparse
import os
import select
import socket
import sys

SETUP_OPCODE = 108
QUERY_EXTENSION_OPCODE = 98


class Connection:
    def __init__(self, index):
        self.index = index
        self.to_server = b""
        self.to_client = b""
        self.client_sequence = 0
        self.server_sequence = 0
        self.setup_seen = False
        self.majors = {}
        self.pending_queries = []


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--listen", required=True)
    parser.add_argument("--connect", required=True)
    parser.add_argument("--log", required=True)
    args = parser.parse_args()
    try:
        os.unlink(args.listen)
    except FileNotFoundError:
        pass
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(args.listen)
    listener.listen(16)
    log = open(args.log, "w", buffering=1)

    def emit(text):
        log.write(text + "\n")
        log.flush()

    def major_name(conn, opcode):
        return conn.majors.get(opcode, f"op{opcode}" if opcode < 128 else f"ext{opcode}")

    def client_frame(conn, buf):
        prefix = f"{conn.index} C {conn.client_sequence}"
        if buf[0] == SETUP_OPCODE:
            name_len = buf[6] | (buf[7] << 8)
            data_len = buf[8] | (buf[9] << 8)
            total = 12 + (name_len + 3) // 4 * 4 + (data_len + 3) // 4 * 4
            name = buf[12:12 + name_len].decode("latin-1", "replace")
            emit(f"{prefix} setup name={name!r}")
            return total
        opcode = buf[0]
        data = buf[1]
        units = buf[2] | (buf[3] << 8)
        total = units * 4
        if total == 0:
            total = (buf[4] | (buf[5] << 8) | (buf[6] << 16) | (buf[7] << 24)) * 4
        major = major_name(conn, opcode)
        if opcode == QUERY_EXTENSION_OPCODE:
            name = buf[8:units * 4].decode("latin-1", "replace").rstrip("\x00")
            emit(f"{prefix} {major} bytes={total} name={name!r}")
        hexdata = buf[:80].hex()
        if opcode < 128:
            emit(f"{prefix} {major} data={data} bytes={total} hex={hexdata}")
        else:
            emit(f"{prefix} {major} minor={data} bytes={total} hex={hexdata}")
        return total

    def server_packet(conn, buf):
        kind = buf[0]
        if not conn.setup_seen and kind == 1 and buf[2] == 11:
            conn.setup_seen = True
            total = 8 + (buf[6] | (buf[7] << 8)) * 4
            vendor_len = buf[24] | (buf[25] << 8)
            vendor = buf[40:40 + vendor_len].decode("latin-1", "replace")
            emit(f"{conn.index} S 0 setup vendor={vendor!r} bytes={total}")
            return total
        sequence = buf[2] | (buf[3] << 8)
        if kind == 0:
            emit(
                f"{conn.index} S {sequence} error code={buf[1]} "
                f"bad={int.from_bytes(buf[4:8], 'little')} "
                f"minor={int.from_bytes(buf[8:10], 'little')} major={buf[10]}"
            )
            return 32
        if kind == 1:
            extra = int.from_bytes(buf[4:8], "little")
            total = 32 + extra * 4
            if conn.pending_queries:
                name = conn.pending_queries.pop(0)
                present = buf[8]
                major = buf[9]
                conn.majors[major] = name if present else f"{name}(absent)"
                emit(
                    f"{conn.index} S {sequence} reply present={present} "
                    f"major={major} first_event={buf[10]} bytes={total} "
                    f"hex={buf[:80].hex()}"
                )
            else:
                emit(f"{conn.index} S {sequence} reply bytes={total} hex={buf[:80].hex()}")
            return total
        # Generic Events carry their extra length at bytes 4..7 in units
        # beyond the fixed 32-byte record; core events are always 32 bytes.
        extra = int.from_bytes(buf[4:8], "little") if kind == 35 else 0
        total = 32 + extra * 4
        emit(
            f"{conn.index} S {sequence} event type={kind} bytes={total} "
            f"hex={buf[:120].hex()}"
        )
        return total

    connections = {}
    next_index = 0
    emit("ready")
    print("ready", flush=True)
    while True:
        sockets = [listener]
        for client, (upstream, _conn) in connections.items():
            sockets.extend([client, upstream])
        readable, _, _ = select.select(sockets, [], [], 10.0)
        if not readable:
            emit("idle")
            continue
        for stream in readable:
            if stream is listener:
                client, _ = listener.accept()
                upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                upstream.connect(args.connect)
                connections[client] = (upstream, Connection(next_index))
                emit(f"{next_index} connect")
                next_index += 1
                continue
            peer = None
            conn = None
            client_side = None
            for client, (upstream, candidate) in connections.items():
                if stream is client:
                    peer, conn, client_side = upstream, candidate, True
                    break
                if stream is upstream:
                    peer, conn, client_side = client, candidate, False
                    break
            if conn is None:
                continue
            try:
                chunk = stream.recv(1 << 16)
            except OSError:
                chunk = b""
            if not chunk:
                emit(f"{conn.index} eof")
                for side in (stream, peer):
                    try:
                        side.close()
                    except OSError:
                        pass
                for client, pair in list(connections.items()):
                    if pair[0] is stream or client is stream:
                        del connections[client]
                        break
                continue
            peer.sendall(chunk)
            if not client_side:
                conn.to_client += chunk
                while len(conn.to_client) >= 32:
                    total = server_packet(conn, conn.to_client)
                    if len(conn.to_client) < total:
                        break
                    conn.to_client = conn.to_client[total:]
                continue
            conn.to_server += chunk
            while len(conn.to_server) >= 4:
                if conn.to_server[0] == SETUP_OPCODE and len(conn.to_server) < 12:
                    break
                total = client_frame(conn, conn.to_server)
                if len(conn.to_server) < total:
                    break
                opcode = conn.to_server[0]
                units = conn.to_server[2] | (conn.to_server[3] << 8)
                if opcode == QUERY_EXTENSION_OPCODE:
                    conn.pending_queries.append(
                        conn.to_server[8:units * 4]
                        .decode("latin-1", "replace")
                        .rstrip("\x00")
                    )
                conn.client_sequence += 1
                conn.to_server = conn.to_server[total:]


if __name__ == "__main__":
    sys.exit(main())

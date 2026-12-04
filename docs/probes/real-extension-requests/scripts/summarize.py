#!/usr/bin/env python3
"""Summarize an x11trace log for the extension-request probe.

Usage: summarize.py sessions/*.trace > summaries.txt

The traces are untouched x11trace 1.4.0 output.  This script only pairs
requests with their replies by sequence number and prints the lines that
matter for the probe: every QueryExtension, every request belonging to one of
the six probed extensions, and the version-negotiation request/reply pairs.
"""

import re
import sys
from pathlib import Path

REQUEST = re.compile(r"^(\d{3}):<:([0-9a-f]{4}):\s*(\d+): (.*)$")
REPLY = re.compile(r"^(\d{3}):>:([0-9a-f]{4}):(\d+): (.*)$")
QUERY_EXTENSION = re.compile(r"Request\(98\): QueryExtension name='([^']*)'")
EXTENSION = re.compile(r"^(XInputExtension|XKEYBOARD|RANDR|MIT-SHM|SYNC|Composite)-Request\((\d+),(\d+)\): (.*)$")
NEGOTIATION = re.compile(r"\b(UseExtension|QueryVersion|Initialize|XIQueryVersion|GetExtensionVersion)\b")

SIX = {"XInputExtension", "XKEYBOARD", "RANDR", "MIT-SHM", "SYNC", "Composite"}


def summarize(path):
    lines = Path(path).read_text(errors="replace").splitlines()
    clients = []
    pending_queries = {}
    queries = []
    extension_requests = []
    pending_versions = {}
    versions = []

    for number, line in enumerate(lines, 1):
        request = REQUEST.match(line)
        if request:
            client, sequence, _length, body = request.groups()
            if client not in clients:
                clients.append(client)
            query = QUERY_EXTENSION.search(body)
            if query:
                pending_queries[(client, sequence)] = (number, query.group(1))
            extension = EXTENSION.match(body)
            if extension:
                extension_requests.append((number, extension.group(1), extension.group(4)))
            if NEGOTIATION.search(body):
                pending_versions[(client, sequence)] = (number, body)
            continue

        reply = REPLY.match(line)
        if not reply:
            continue
        client, sequence, _length, body = reply.groups()
        if (client, sequence) in pending_queries and body.startswith("Reply to QueryExtension:"):
            request_number, name = pending_queries.pop((client, sequence))
            present = "present=true" in body
            queries.append((request_number, name, present, number, body))
        if (client, sequence) in pending_versions and body.startswith("Reply to "):
            request_number, request_body = pending_versions.pop((client, sequence))
            versions.append((request_number, request_body, number, body))

    print(f"### {path} ({len(lines)} lines; client connections: {', '.join(clients)})")
    print("QueryExtension requests:")
    for request_number, name, present, reply_number, body in queries:
        print(f"  L{request_number:<4} {name:<24} {'present' if present else 'absent '}  reply L{reply_number}")
    print("Extension requests:")
    for number, name, body in extension_requests:
        print(f"  L{number:<4} {name:<16} {body}")
    print("Version negotiation:")
    for request_number, request_body, reply_number, reply_body in versions:
        print(f"  L{request_number:<4} {request_body}")
        print(f"  L{reply_number:<4} {reply_body}")
    print()


if __name__ == "__main__":
    for trace in sys.argv[1:]:
        summarize(trace)

#!/usr/bin/env python3
"""Assert wire evidence recorded by `xwire.py` against the frozen design.

Each subcommand is one UAT judgment.  The reference trace is the frozen GTK3
Xvfb record under `docs/probes/real-extension-requests/`; core request forms
and error forms are compared with it, never replayed.

usage: check-wire.py SUBCOMMAND --wire LOG [--reference TRACE]
"""
import argparse
import re
import shlex
import sys

REQUEST = re.compile(r"^(\d+) C (\d+) (\S+)(?: (.*))?$")
REPLY = re.compile(
    r"^(\d+) S (\d+) reply(?: present=(\d+) major=(\d+) first_event=(\d+))? "
    r"bytes=(\d+) hex=([0-9a-f]*)$"
)
ERROR = re.compile(r"^(\d+) S (\d+) error code=(\d+) bad=(\d+) minor=(\d+) major=(\d+)$")
EVENT = re.compile(r"^(\d+) S (\d+) event type=(\d+)(?: bytes=\d+)? hex=([0-9a-f]*)")
REFERENCE_REQUEST = re.compile(r"Request\((\d+)\)")
REFERENCE_ERROR = re.compile(r"Error (\d+)=[^:]+: major=(\d+), minor=(\d+)")


class Wire:
    def __init__(self, path):
        requests = []
        replies = {}
        errors = []
        events = []
        for order, line in enumerate(open(path, encoding="utf-8")):
            line = line.rstrip("\n")
            line = line.rstrip("\n")
            match = REQUEST.match(line)
            if match:
                conn, sequence, name, rest = match.groups()
                if name == "setup" or "connect" in line:
                    continue
                fields = {}
                for part in shlex.split(rest or ""):
                    if "=" in part:
                        key, value = part.split("=", 1)
                        fields[key] = value
                requests.append(
                    {
                        "conn": int(conn),
                        "sequence": int(sequence),
                        "name": name,
                        "fields": fields,
                        "order": order,
                    }
                )
                continue
            match = REPLY.match(line)
            if match:
                conn, sequence, present, major, first_event, _size, hexdata = match.groups()
                replies[(int(conn), int(sequence))] = {
                    "present": None if present is None else int(present),
                    "major": None if major is None else int(major),
                    "first_event": None if first_event is None else int(first_event),
                    "hex": hexdata,
                }
                continue
            match = ERROR.match(line)
            if match:
                conn, sequence, code, _bad, minor, major = match.groups()
                errors.append(
                    {
                        "conn": int(conn),
                        "sequence": int(sequence),
                        "code": int(code),
                        "minor": int(minor),
                        "major": int(major),
                        "order": order,
                    }
                )
            match = EVENT.match(line)
            if match:
                conn, sequence, kind, hexdata = match.groups()
                events.append(
                    {
                        "conn": int(conn),
                        "sequence": int(sequence),
                        "type": int(kind),
                        "hex": hexdata,
                        "order": order,
                    }
                )
        counts = {}
        for request in requests:
            counts[request["conn"]] = counts.get(request["conn"], 0) + 1
        primary = max(counts, key=counts.get) if counts else 0
        self.requests = [request for request in requests if request["conn"] == primary]
        self.replies = {key: value for key, value in replies.items() if key[0] == primary}
        self.all_errors = errors
        self.errors = [error for error in errors if error["conn"] == primary]
        self.events = [event for event in events if event["conn"] == primary]

    def reply_of(self, request):
        return self.replies.get((request["conn"], request["sequence"]))

    def by_name(self, name):
        return [request for request in self.requests if request["name"] == name]

    def minors(self, name):
        return [
            int(request["fields"]["minor"])
            for request in self.by_name(name)
            if "minor" in request["fields"]
        ]

    def core_opcodes(self):
        return {
            int(request["name"][2:])
            for request in self.requests
            if request["name"].startswith("op")
        }

    def extension_requests(self):
        return [request for request in self.requests if not request["name"].startswith("op")]


def field(hexdata, offset, size):
    return int.from_bytes(bytes.fromhex(hexdata[offset * 2:(offset + size) * 2]), "little")


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    return 1


def reference_core_opcodes(paths):
    opcodes = set()
    for path in paths:
        opcodes |= {int(match.group(1)) for match in REFERENCE_REQUEST.finditer(open(path).read())}
    return opcodes


def reference_errors(paths):
    forms = set()
    for path in paths:
        forms |= {
            (int(code), int(major), int(minor))
            for code, major, minor in REFERENCE_ERROR.findall(open(path).read())
        }
    return forms


def check_errors(wire, reference):
    allowed = reference_errors(reference)
    for error in wire.errors:
        form = (error["code"], error["major"], error["minor"])
        if form not in allowed:
            return fail(f"server error code={form[0]} major={form[1]} minor={form[2]} "
                        f"is not in the reference error set")
    return 0


def check_gtk_core(wire, reference):
    result = check_errors(wire, reference)
    if result:
        return result
    # The harness gives the probe X focus after seat activation (TC-161), so
    # SetInputFocus is expected here even though the WM-less Xvfb reference
    # never sends it.
    unexpected = wire.core_opcodes() - reference_core_opcodes(reference) - {42}
    if unexpected:
        return fail(f"core opcodes absent from the reference: {sorted(unexpected)}")
    extensions = {request["name"] for request in wire.extension_requests()}
    extensions -= {"XKEYBOARD"}
    if extensions:
        return fail(f"unexpected extension requests: {sorted(extensions)}")
    order = wire.minors("XKEYBOARD")
    if not order:
        return fail("the client never negotiated XKEYBOARD")
    if not (0 in order and 1 in order and 21 in order):
        return fail(f"XKEYBOARD 1.0, SelectEvents and PerClientFlags are not all present: {order}")
    if not (order.index(0) < order.index(1) < order.index(21)):
        return fail(f"XKEYBOARD negotiation order is {order}")
    negotiation = next(
        request for request in wire.by_name("XKEYBOARD") if request["fields"].get("minor") == "0"
    )
    reply = wire.reply_of(negotiation)
    if reply is None or len(reply["hex"]) < 24:
        return fail("XKEYBOARD UseExtension got no reply")
    if field(reply["hex"], 1, 1) != 1:
        return fail("XKEYBOARD UseExtension was not supported")
    if field(reply["hex"], 8, 2) != 1 or field(reply["hex"], 10, 2) != 0:
        return fail("XKEYBOARD did not negotiate version 1.0")
    return 0


def check_gtk_xrandr(wire, reference):
    result = check_errors(wire, reference)
    if result:
        return result
    ranks = wire.by_name("RANDR")
    if not ranks:
        return fail("the client never negotiated RANDR")
    version = next(request for request in ranks if request["fields"].get("minor") == "0")
    reply = wire.reply_of(version)
    if reply is None or len(reply["hex"]) < 24:
        return fail("RANDR QueryVersion got no reply")
    if field(reply["hex"], 8, 4) != 1 or field(reply["hex"], 12, 4) != 6:
        return fail("RANDR did not negotiate version 1.6")
    minors = wire.minors("RANDR")
    for needed, label in [
        (25, "GetScreenResourcesCurrent"),
        (42, "GetMonitors"),
        (9, "GetOutputInfo"),
        (20, "GetCrtcInfo"),
        (15, "GetOutputProperty"),
    ]:
        if needed not in minors:
            return fail(f"RANDR {label} (minor {needed}) was not read")
    edid = next(request for request in ranks if request["fields"].get("minor") == "15")
    reply = wire.reply_of(edid)
    if reply is None or len(reply["hex"]) < 24:
        return fail("the EDID property read got no reply")
    if field(reply["hex"], 1, 1) != 0 or field(reply["hex"], 8, 4) != 0:
        return fail("the EDID property was not absent")
    names = []
    for request in wire.by_name("op17"):
        reply = wire.reply_of(request)
        if reply is None:
            continue
        length = field(reply["hex"], 8, 2)
        names.append(bytes.fromhex(reply["hex"][64:64 + length * 2]).decode("latin-1"))
    if not any("X11-1" in name for name in names):
        return fail(f"no monitor name lookup returned X11-1: {names}")
    return 0


def advertised_major(wire, name):
    for request in wire.by_name("op98"):
        if request["fields"].get("name", "").strip("'") == name:
            reply = wire.reply_of(request)
            return reply["major"] if reply is not None and reply["present"] == 1 else None
    return None


def advertised_first_event(wire, name):
    for request in wire.by_name("op98"):
        if request["fields"].get("name", "").strip("'") == name:
            reply = wire.reply_of(request)
            return (
                reply["first_event"]
                if reply is not None and reply["present"] == 1
                else None
            )
    return None


def advertised(wire, name):
    for request in wire.by_name("op98"):
        if request["fields"].get("name", "").strip("'") == name:
            reply = wire.reply_of(request)
            return reply is not None and reply["present"] == 1
    return False


def check_shm(wire, expect):
    if expect == "on":
        major = advertised_major(wire, "MIT-SHM")
        if major is None:
            return fail("MIT-SHM was not advertised")
        if any(error["major"] == major for error in wire.errors):
            return fail("valid SHM requests produced X errors")
        return 0
    if advertised(wire, "MIT-SHM"):
        return fail("MIT-SHM was advertised with the extension disabled")
    if any(
        request["name"] == "MIT-SHM" and "minor" in request["fields"]
        for request in wire.requests
    ):
        return fail("MIT-SHM requests appeared with the extension disabled")
    return 0


def check_render(wire, expect):
    has_requests = any(
        request["name"] == "RENDER" and "minor" in request["fields"]
        for request in wire.requests
    )
    if expect == "on":
        major = advertised_major(wire, "RENDER")
        if major is None:
            return fail("RENDER was not advertised")
        if any(error["major"] == major for error in wire.errors):
            return fail("RENDER requests produced X errors")
        return 0
    if advertised(wire, "RENDER"):
        return fail("RENDER was advertised with the extension disabled")
    if has_requests:
        return fail("RENDER requests appeared with the extension disabled")
    return 0


def check_xrandr_query(wire):
    if not advertised(wire, "RANDR"):
        return fail("RANDR was not advertised")
    version = next(
        (request for request in wire.by_name("RANDR") if request["fields"].get("minor") == "0"),
        None,
    )
    reply = wire.reply_of(version) if version is not None else None
    if reply is None or len(reply["hex"]) < 24:
        return fail("RANDR QueryVersion got no reply")
    if field(reply["hex"], 8, 4) != 1 or field(reply["hex"], 12, 4) != 6:
        return fail("RANDR did not negotiate version 1.6")
    minors = wire.minors("RANDR")
    if 8 not in minors and 25 not in minors:
        return fail("xrandr did not read the screen resources")
    for needed, label in [(9, "GetOutputInfo"), (20, "GetCrtcInfo")]:
        if needed not in minors:
            return fail(f"xrandr did not read {label} (minor {needed})")
    if wire.errors:
        return fail("xrandr --query received X errors")
    return 0


def check_synthetic_completion(wire):
    base = advertised_first_event(wire, "MIT-SHM")
    if base is None:
        return fail("MIT-SHM was not advertised")
    send = [request for request in wire.by_name("op25") if "hex" in request["fields"]]
    if not send:
        return fail("the client never sent its generated Completion")
    payload = bytes.fromhex(send[-1]["fields"]["hex"])[12:44]
    if payload[0] & 0x7F != base:
        return fail("the generated event does not carry the MIT-SHM code")
    delivered = next(
        (
            event
            for event in wire.events
            if event["type"] == (base | 0x80)
            and event["sequence"] == send[-1]["sequence"]
        ),
        None,
    )
    if delivered is None:
        return fail("the client-generated Completion never reached its creator")
    for offset, size, label in [
        (4, 4, "drawable"),
        (10, 1, "major"),
        (11, 1, "pad"),
        (12, 4, "shmseg"),
        (16, 4, "offset"),
    ]:
        sent_value = int.from_bytes(payload[offset:offset + size], "little")
        got_value = int.from_bytes(bytes.fromhex(delivered["hex"][offset * 2:(offset + size) * 2]), "little")
        if sent_value != got_value:
            return fail(f"the delivered Completion changed its {label}")
    for event in wire.events:
        if event["type"] != base:
            continue
        shmseg = int.from_bytes(bytes.fromhex(event["hex"][24:32]), "little")
        if shmseg == int.from_bytes(payload[12:16], "little"):
            return fail("the synthetic payload was treated as a server Completion")
    return 0


def request_bytes(request):
    return bytes.fromhex(request["fields"].get("hex", ""))


def unexpected_errors(wire):
    # `xdpyinfo` probes QueryBestSize, which the frozen design does not cover
    # (TSI-4966).  It is a diagnostic client, not part of the journey.
    return [
        error
        for error in wire.all_errors
        if not (error["major"] == 97 and error["code"] == 1)
    ]


def check_xeyes(wire):
    errors = unexpected_errors(wire)
    if errors:
        return fail(f"the xeyes session produced {len(errors)} X error(s)")
    masks = [
        request
        for request in wire.by_name("SHAPE")
        if request["fields"].get("minor") == "2"
    ]
    if not masks:
        return fail("no SHAPE Mask request was recorded")
    mask = masks[0]
    data = request_bytes(mask)
    if len(data) < 20:
        return fail("the SHAPE Mask request is truncated")
    if data[4] != 0 or data[5] != 0:
        return fail(f"the mask is not Set/Bounding: op={data[4]} kind={data[5]}")
    x_offset = int.from_bytes(data[12:14], "little", signed=True)
    y_offset = int.from_bytes(data[14:16], "little", signed=True)
    if x_offset != 0 or y_offset != 0:
        return fail(f"the mask offsets are ({x_offset}, {y_offset}), not zero")
    window = int.from_bytes(data[8:12], "little")
    maps = [
        request
        for request in wire.by_name("op8")
        if int.from_bytes(request_bytes(request)[4:8], "little") == window
    ]
    if not maps:
        return fail("the shaped window was never mapped")
    if mask["order"] > maps[0]["order"]:
        return fail("the mask was set after the window was mapped")
    exposes = [event for event in wire.events if event["type"] == 12]
    if not exposes:
        return fail("the shaped child never received Expose")
    expose = exposes[0]
    child = int.from_bytes(bytes.fromhex(expose["hex"])[4:8], "little")
    fills = [
        request
        for request in wire.by_name("op71")
        if int.from_bytes(request_bytes(request)[4:8], "little") == child
    ]
    if not fills:
        return fail("the shaped child never received a depth-24 arc fill")
    if expose["order"] > fills[0]["order"]:
        return fail("the first depth-24 arc fill preceded the child Expose")
    return 0


def check_present(wire):
    errors = unexpected_errors(wire)
    if errors:
        return fail(f"the present session produced {len(errors)} X error(s)")
    for name in ("XFIXES", "DAMAGE", "Present", "Generic Event Extension"):
        if not advertised(wire, name):
            return fail(f"{name} was not advertised")
    present_major = advertised_major(wire, "Present")
    if present_major is None:
        return fail("Present has no major opcode")
    versions = {}
    for name, expected in (("XFIXES", (2, 0)), ("DAMAGE", (1, 1)), ("Present", (1, 0))):
        request = next(
            (item for item in wire.by_name(name) if item["fields"].get("minor") == "0"),
            None,
        )
        reply = wire.reply_of(request) if request is not None else None
        if reply is None or len(reply["hex"]) < 32:
            return fail(f"{name} QueryVersion got no reply")
        major = field(reply["hex"], 8, 4)
        minor = field(reply["hex"], 12, 4)
        versions[name] = (major, minor)
        if (major, minor) != expected:
            return fail(f"{name} negotiated {major}.{minor}, expected {expected[0]}.{expected[1]}")
    if versions["Present"] != (1, 0):
        return fail("Present did not negotiate 1.0")
    xfixes_minors = wire.minors("XFIXES")
    for needed, label in [(5, "CreateRegion"), (19, "FetchRegion"), (10, "DestroyRegion")]:
        if needed not in xfixes_minors:
            return fail(f"XFIXES {label} (minor {needed}) was not used")
    damage_minors = wire.minors("DAMAGE")
    for needed, label in [(1, "Create"), (3, "Subtract"), (2, "Destroy")]:
        if needed not in damage_minors:
            return fail(f"DAMAGE {label} (minor {needed}) was not used")
    subtracts = [
        request for request in wire.by_name("DAMAGE") if request["fields"].get("minor") == "3"
    ]
    if not subtracts:
        return fail("no DAMAGE Subtract was sent")
    data = request_bytes(subtracts[0])
    if int.from_bytes(data[8:12], "little") != 0 or int.from_bytes(data[12:16], "little") == 0:
        return fail("Subtract did not use a parts region with a None repair")
    selects = [
        request for request in wire.by_name("Present") if request["fields"].get("minor") == "3"
    ]
    if not selects:
        return fail("no Present SelectInput was sent")
    masks = [int.from_bytes(request_bytes(request)[12:16], "little") for request in selects]
    if 6 not in masks or 0 not in masks:
        return fail(f"SelectInput masks {masks} do not select Idle|Complete then remove")
    pixmaps = [
        request for request in wire.by_name("Present") if request["fields"].get("minor") == "1"
    ]
    if len(pixmaps) < 2:
        return fail("fewer than two PresentPixmap requests")
    first = request_bytes(pixmaps[0])
    second = request_bytes(pixmaps[1])
    if int.from_bytes(first[12:16], "little") != 1:
        return fail("the first PresentPixmap serial is not 1")
    if int.from_bytes(first[20:24], "little") == 0:
        return fail("the first PresentPixmap carried no update region")
    if int.from_bytes(second[12:16], "little") != 2:
        return fail("the second PresentPixmap serial is not 2")
    if int.from_bytes(second[20:24], "little") != 0:
        return fail("the second PresentPixmap reused the update region")
    idles = [
        event
        for event in wire.events
        if event["type"] == 35
        and int(event["hex"][2:4], 16) == present_major
        and field(event["hex"], 8, 2) == 2
    ]
    if not idles:
        return fail("no Present IdleNotify was delivered")
    if not (pixmaps[0]["order"] < idles[0]["order"] < pixmaps[1]["order"]):
        return fail("IdleNotify did not fall between the two PresentPixmap requests")
    notifies = [
        request for request in wire.by_name("Present") if request["fields"].get("minor") == "2"
    ]
    if not notifies:
        return fail("no Present NotifyMSC was sent")
    completes = [
        event
        for event in wire.events
        if event["type"] == 35
        and int(event["hex"][2:4], 16) == present_major
        and field(event["hex"], 8, 2) == 1
    ]
    kinds = [(event["order"], event["hex"][20:22]) for event in completes]
    if not any(kind == "01" and order > notifies[0]["order"] for order, kind in kinds):
        return fail("NotifyMSC produced no Complete with kind NotifyMSC")
    if not any(kind == "00" for _, kind in kinds):
        return fail("no PresentPixmap Complete was delivered")
    return 0


def check_cairo_core(wire):
    puts = [r for r in wire.by_name("op72") if r["fields"].get("data") == "2"]
    if not puts:
        return fail("no packed core PutImage was observed")
    if any(request["name"] in {"RENDER", "MIT-SHM"} for request in wire.requests):
        return fail("a RENDER or MIT-SHM request appeared in the core-only profile")
    if wire.errors:
        return fail("the core-only cairo run produced X errors")
    return 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "command",
        choices=[
            "errors",
            "gtk-core",
            "gtk-xrandr",
            "shm",
            "render",
            "synthetic-shm",
            "cairo-core",
            "xrandr-query",
            "xeyes",
            "present",
        ],
    )
    parser.add_argument("--wire", required=True)
    parser.add_argument("--reference", nargs="+")
    parser.add_argument("--expect", choices=["on", "off"], default="on")
    args = parser.parse_args()
    wire = Wire(args.wire)
    if args.command == "errors":
        return check_errors(wire, args.reference)
    if args.command == "gtk-core":
        return check_gtk_core(wire, args.reference)
    if args.command == "gtk-xrandr":
        return check_gtk_xrandr(wire, args.reference)
    if args.command == "shm":
        return check_shm(wire, args.expect)
    if args.command == "render":
        return check_render(wire, args.expect)
    if args.command == "synthetic-shm":
        return check_synthetic_completion(wire)
    if args.command == "xrandr-query":
        return check_xrandr_query(wire)
    if args.command == "xeyes":
        return check_xeyes(wire)
    if args.command == "present":
        return check_present(wire)
    return check_cairo_core(wire)


if __name__ == "__main__":
    sys.exit(main())

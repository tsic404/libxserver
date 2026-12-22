#!/usr/bin/env python3
"""Assert the host-input host/entry/wire evidence from a host-input.sh run.

The checks compare the host trace (ABI v2 records and results), the independent
Xlib/XInput2 client log, the input-driver log, and the recorded wire frames.
"""
import argparse
import json
import re
import sys

UNIT = 1 << 32


def load_jsonl(path):
    records = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                records.append(json.loads(line))
    return records


class Checker:
    def __init__(self):
        self.failures = []
        self.checks = 0

    def check(self, condition, message):
        self.checks += 1
        if not condition:
            self.failures.append(message)

    def require(self):
        if self.failures:
            for failure in self.failures:
                print("FAIL:", failure, file=sys.stderr)
            print(
                f"{len(self.failures)} of {self.checks} host input evidence checks failed",
                file=sys.stderr,
            )
            sys.exit(1)
        print(f"Host input evidence: {self.checks} checks passed")


def events(records, name):
    return [record for record in records if record.get("event") == name]


def xi_events(records, name):
    return [
        record
        for record in records
        if record.get("event") == "xi_event" and record.get("name") == name
    ]


def core_keys(records, kind):
    return [
        record
        for record in records
        if record.get("event") == "core_key"
        and record.get("type") == kind
        and record.get("window") == "A"
    ]


def axis_values(motion):
    return {entry["axis"]: entry["value"] for entry in motion.get("valuators", [])}


def parse_wire(path):
    ge_types = []
    core_types = []
    core_by_conn = {}
    pattern = re.compile(r"event type=(\d+) bytes=\d+ hex=([0-9a-f]+)")
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            match = pattern.search(line)
            if match is None:
                continue
            conn_match = re.match(r"(\d+) [CS] ", line)
            conn = conn_match.group(1) if conn_match else "?"
            event_type = int(match.group(1))
            raw = bytes.fromhex(match.group(2))
            if event_type == 35 and len(raw) >= 10:
                ge_types.append(int.from_bytes(raw[8:10], "little"))
            else:
                core_types.append(event_type)
                core_by_conn.setdefault(conn, []).append(event_type)
    return ge_types, core_types, core_by_conn


def check_capability(checker, trace):
    ready = events(trace, "ready")
    checker.check(len(ready) == 1, "expected exactly one ready record")
    if ready:
        checker.check(ready[0]["abi"] == 2, "ready record is not ABI 2")
        checker.check(ready[0]["profiles"] == 65, "xi2_modern (bit 6) not enabled")
    capability = events(trace, "host_input_capability")
    checker.check(
        any(item.get("status") == "OK" and item.get("profile_bit") == 6
            for item in capability),
        "host input capability was not published as OK for bit 6",
    )
    keymaps = events(trace, "input_keymap")
    installed = [item for item in keymaps if item.get("status") == "OK"]
    checker.check(
        len(installed) >= 3
        and installed[0]["revision"] == 1
        and installed[0]["groups"] == 2
        and installed[1]["revision"] == 2
        and installed[1]["groups"] == 2,
        "initial fixture and real-host two-group keymaps were not installed",
    )
    failed = [item for item in keymaps if item.get("status") == "UNSUPPORTED"]
    checker.check(
        any(item["revision"] == 3 for item in failed),
        "failed keymap replacement did not reuse the candidate revision",
    )
    checker.check(
        sum(
            1
            for item in failed
            if item["revision"] == 3 and item.get("groups", 0) == 0
        )
        >= 3,
        "unrepresentable host keymaps (wide group name, >2 levels, multi-symbol level) were not all rejected",
    )
    checker.check(
        len(installed) >= 3
        and installed[2]["revision"] == 3
        and installed[2]["groups"] == 3,
        "an expressible keymap replacement after rejected candidates did not succeed at revision 3",
    )
    revisions = [item["revision"] for item in installed]
    checker.check(
        revisions == sorted(revisions)
        and len(revisions) == len(set(revisions))
        and revisions == [1, 2, 3],
        f"installed keymap revisions are not exactly 1,2,3: {revisions}",
    )


def check_grants(checker, trace):
    grants = events(trace, "input_grant")
    initial = grants[:3]
    checker.check(
        [(item["role"], item["device"], item["capabilities"]) for item in initial]
        == [("pointer", 4, 25), ("keyboard", 5, 2), ("touch", 6, 4)],
        "initial grant roles/capabilities/IDs are not pointer=4 keyboard=5 touch=6",
    )
    second_pointers = [
        item["device"]
        for item in grants
        if item["role"] == "pointer" and item["device"] > 14
    ]
    checker.check(
        len(second_pointers) >= 2
        and second_pointers[0] < second_pointers[1],
        f"second pointer source did not receive two distinct grant generations: {second_pointers}",
    )
    for role in ("pointer", "keyboard", "touch"):
        ids = [item["device"] for item in grants if item["role"] == role]
        checker.check(
            all(earlier < later for earlier, later in zip(ids, ids[1:])),
            f"{role} grant IDs are not strictly increasing",
        )
    pointer_grants = [item["device"] for item in grants if item["role"] == "pointer"]
    checker.check(
        len(pointer_grants) >= 4
        and all(
            earlier < later for earlier, later in zip(pointer_grants, pointer_grants[1:])
        ),
        f"multiple pointer sources did not allocate unique increasing grant IDs: {pointer_grants}",
    )
    revokes = events(trace, "input_revoke")
    checker.check(
        [(item["role"], item["device"]) for item in revokes[:2]]
        == [("pointer", 4), ("touch", 6)]
        and all(item["status"] == "OK" for item in revokes),
        "revocations did not target the held pointer and touch slaves",
    )
    second_pointer = second_pointers[0] if len(second_pointers) >= 2 else None
    second_pointer_regrant = second_pointers[1] if len(second_pointers) >= 2 else None
    checker.check(
        second_pointer is not None
        and any(
            item["role"] == "pointer"
            and item["device"] == second_pointer
            and item["status"] == "OK"
            for item in revokes
        )
        and any(
            item["role"] == "pointer"
            and item["device"] == second_pointer_regrant
            and item["status"] == "OK"
            for item in grants
        ),
        "revoking the second pointer source did not leave a distinct replacement generation",
    )
    # A revoked/retired generation must never be granted again afterwards.
    last_grant_index = {}
    for index, item in enumerate(trace):
        if item.get("event") == "input_grant":
            last_grant_index[item["device"]] = index
    retired = {
        item["device"]
        for index, item in enumerate(trace)
        if item.get("event") == "input_revoke"
        and last_grant_index.get(item["device"], -1) > index
    }
    checker.check(
        not retired,
        "a retired device ID was reused",
    )


def check_client_devices(checker, client):
    connected = events(client, "connected")
    checker.check(
        len(connected) == 1
        and connected[0]["xi_major"] == 2
        and connected[0]["xi_minor"] == 3
        and connected[0]["xkb"] is True,
        "client did not negotiate XI2 2.3 and XKB",
    )
    device_logs = events(client, "devices")
    checker.check(len(device_logs) >= 1, "client did not query devices")
    if device_logs:
        names = {device["id"]: device["name"] for device in device_logs[0]["devices"]}
        checker.check(
            names.get(4) == "host pointer 4"
            and names.get(5) == "host keyboard 5"
            and names.get(6) == "host touch 6",
            "slave names do not match host pointer/keyboard/touch <ID>",
        )
    key_logs = events(client, "keys")
    checker.check(
        len(key_logs) >= 4,
        "client did not query keyboard mapping before/after layout and barriers",
    )
    untagged_keys = [item for item in key_logs if "tag" not in item]
    if untagged_keys:
        rows = untagged_keys[0]["rows"]
        checker.check(
            untagged_keys[0]["keysyms_per_keycode"] == 4
            and rows[0] == [0x61, 0x41, 0x71, 0]
            and rows[1] == [0, 0, 0, 0],
            "GetKeyboardMapping is not [a,A,q,NoSymbol] with an empty key 39",
        )
        # After the real host layout replacement and across the lock/unlock and
        # seat-switch barriers the three-group mapping must survive intact,
        # not merely return some keymap with the expected width.
        for later in untagged_keys[1:]:
            later_rows = later["rows"]
            checker.check(
                later["keysyms_per_keycode"] == 6
                and later_rows[0] == [0x61, 0x41, 0x71, 0, 0x77, 0]
                and later_rows[1] == [0, 0, 0, 0, 0, 0],
                "replaced keymap snapshot did not survive across the barrier",
            )
    tagged_states = {
        item["tag"]: item for item in events(client, "xkb_state") if "tag" in item
    }
    tagged_keys = {item["tag"]: item for item in key_logs if "tag" in item}
    for tag in ("reject_long", "reject_deep", "reject_multi"):
        checker.check(
            tag in tagged_states and tag in tagged_keys,
            f"unrepresentable keymap candidate {tag} did not query preserved state and keymap",
        )
        if tag not in tagged_states or tag not in tagged_keys:
            continue
        state = tagged_states[tag]
        keys = tagged_keys[tag]
        checker.check(
            (state["group"], state["locked_group"], state["latched_group"])
            == (1, 1, 0),
            f"rejected keymap candidate {tag} changed the committed group state",
        )
        checker.check(
            keys["keysyms_per_keycode"] == 4
            and keys["rows"][0] == [0x61, 0x41, 0x71, 0]
            and keys["rows"][1] == [0, 0, 0, 0],
            f"rejected keymap candidate {tag} changed the committed keymap",
        )


def check_scroll(checker, trace, client, driver, native):
    inputs = events(trace, "input_submit")
    scrolls = [
        item
        for item in inputs
        if item.get("kind") == 6 and item.get("status") == "OK"
    ]
    expected = [
        (4, 2, 4294967296),
        (4, 2, 1073741824),
        (4, 2, -1073741824),
        (4, 2, -4294967296),
        (4, 2, -3221225472),
        (4, 3, 4294967296),
        (4, 3, 1073741824),
        (4, 3, -2147483648),
        (4, 3, -4294967296),
    ]
    checker.check(
        [(item["device"], item["detail"], item["delta"]) for item in scrolls] == expected,
        "host scroll records do not match normalized/quantized 32.32 deltas",
    )
    # Negative control: the first wheel step must be one tick (2^32), not the
    # raw wlroots displacement 0.1015625 or a value120-scaled multiple.
    checker.check(
        scrolls[:1] and scrolls[0]["delta"] == 4294967296,
        "wheel step did not normalize to exactly one tick",
    )
    motions = xi_events(client, "XI_Motion")
    def axis_fixed(motion, axis):
        for entry in motion.get("valuators", []):
            if entry["axis"] == axis:
                return entry["fixed"]
        return None

    vertical = [
        axis_fixed(motion, 2)
        for motion in motions
        if motion["deviceid"] == 4 and 2 in axis_values(motion)
    ]
    horizontal = [
        axis_fixed(motion, 3)
        for motion in motions
        if motion["deviceid"] == 4 and 3 in axis_values(motion)
    ]
    checker.check(
        vertical == [4294967296, 5368709120, 4294967296, 0, -3221225472],
        f"vertical cumulative fixed values are {vertical}",
    )
    checker.check(
        horizontal == [4294967296, 5368709120, 3221225472, -1073741824],
        f"horizontal cumulative fixed values are {horizontal}",
    )
    wheel_driver = [item for item in driver if item.get("event") == "wheel"]
    checker.check(
        [(item["axis"], round(item["value"], 6), item["discrete"])
         for item in wheel_driver]
        == [("vertical", 0.1, 120), ("vertical", -0.1, -120),
            ("vertical", 0.1, 120), ("vertical", -0.1, -120),
            ("horizontal", 0.1, 120), ("horizontal", -0.1, -120)],
        "driver wheel value120 sequence differs from the UAT script",
    )
    axis_driver = [item for item in driver if item.get("event") == "axis"]
    checker.check(
        [(item["axis"], item["value"]) for item in axis_driver]
        == [("horizontal", -0.25), ("vertical", 0.25), ("vertical", -0.25),
            ("vertical", -0.75), ("horizontal", 0.25), ("horizontal", -0.5),
            ("vertical", 0.25)],
        "driver smooth axis sequence differs from the UAT script",
    )
    native_axes = events(native, "native_axis")
    checker.check(
        [(item["axis"], item["value"], item["discrete"]) for item in native_axes]
        == [(0, 0.1015625, 1), (1, -0.25, 0), (0, -0.1015625, -1)],
        f"native Wayland axis observations are {native_axes}",
    )
    # The native log has no X-seat axis records: its 3 records are exactly the
    # pre-activation observations asserted above.
    checker.check(
        len(native_axes) == 3,
        "native axis received an event after the X seat took ownership",
    )
    checker.check(
        bool(native_axes)
        and bool(scrolls)
        and max(item["t_ms"] for item in native_axes)
        < min(item["t_ms"] for item in scrolls),
        "native axis observation is not strictly before X-owned scroll",
    )
    focus = events(native, "focus")
    checker.check(
        any(item["in"] is True for item in focus)
        and any(item["in"] is False for item in focus),
        "native observer did not lose focus when the X seat took the pointer",
    )
    button_presses = [
        event
        for event in xi_events(client, "XI_ButtonPress")
        if event["deviceid"] == 4 and event["detail"] == 4
    ]
    button_releases = [
        event
        for event in xi_events(client, "XI_ButtonRelease")
        if event["deviceid"] == 4 and event["detail"] == 4
    ]
    checker.check(
        len(button_presses) == 1
        and button_presses[0]["flags"] & 65536 != 0
        and len(button_releases) == 1
        and button_releases[0]["flags"] & 65536 != 0,
        "emulated scroll button pair lacks the PointerEmulated flag",
    )


def check_touch(checker, trace, client):
    touches = [
        item
        for item in events(trace, "input_submit")
        if item.get("kind") in (7, 8, 9) and item.get("status") == "OK"
    ]
    sequence = [(item["kind"], item["detail"], item["x"], item["y"]) for item in touches]
    checker.check(
        (7, 1, 200, 150) in sequence
        and (8, 1, 700, 150) in sequence
        and (9, 1, 700, 150) in sequence,
        "touch A sequence (begin/move-to-B/end) missing from host records",
    )
    begins = xi_events(client, "XI_TouchBegin")
    updates = xi_events(client, "XI_TouchUpdate")
    ends = xi_events(client, "XI_TouchEnd")
    checker.check(
        all(event["window"] == "A" for event in begins + updates + ends),
        "a touch event reached window B",
    )
    checker.check(
        any(event["detail"] == 1 and event["deviceid"] == 6 for event in begins)
        and any(event["detail"] == 1 and event["deviceid"] == 6 for event in updates)
        and any(event["detail"] == 1 and event["deviceid"] == 6 for event in ends),
        "contact 1 did not deliver Begin/Update/End on slave 6",
    )
    moved = [event for event in updates if event["detail"] == 1]
    checker.check(
        len(moved) == 1 and moved[0]["root_x"] == 700,
        "touch update did not follow the finger to B's root position",
    )
    checker.check(
        all(event["sourceid"] == event["deviceid"] for event in begins + updates + ends),
        "touch sourceid differs from deviceid",
    )
    revoked_end = [
        event
        for event in ends
        if event["detail"] == 2 and event["deviceid"] == 6
    ]
    checker.check(
        len(revoked_end) == 1,
        "revoking the touch slave did not close the active contact with TouchEnd",
    )
    drops = events(trace, "input_drop")
    checker.check(
        any(item["kind"] == 9 and item["reason"] == "revoked" for item in drops),
        "late touch up after revocation was not dropped",
    )
    barrier_end = [
        event
        for event in ends
        if event["detail"] == 4 and event["deviceid"] == 8
    ]
    checker.check(
        len(barrier_end) == 1,
        "active touch crossing the lock barrier did not receive TouchEnd on the old slave",
    )
    checker.check(
        any(event["detail"] == 4 and event["deviceid"] == 8 for event in begins),
        "active touch crossing the lock barrier did not begin on the old slave",
    )
    checker.check(
        not any(
            item.get("kind") == 9 and item.get("wlr_touch") == 5
            for item in events(trace, "input_submit")
        ),
        "late touch end for the barrier-crossing contact entered the new generation",
    )
    checker.check(
        any(
            item["kind"] == 9 and item["reason"] == "orphaned"
            for item in drops
        ),
        "late touch up for the barrier-crossing contact was not dropped as orphaned",
    )


def check_pointer_routing(checker, trace, client):
    phases = {
        item["name"]: index
        for index, item in enumerate(trace)
        if item.get("event") == "phase"
    }
    switch_index = phases.get("seat-switch", 0)
    revokes = events(trace, "input_revoke")
    first_pointer_revoke = next(
        (
            index
            for index, item in enumerate(trace)
            if index > switch_index
            and item.get("event") == "input_revoke"
            and item.get("role") == "pointer"
        ),
        None,
    )
    checker.check(
        first_pointer_revoke is not None,
        "no per-source pointer revocation occurred after the seat switch",
    )
    if first_pointer_revoke is None:
        return
    revoked_pointer = trace[first_pointer_revoke]["device"]
    interleaved = [
        item
        for index, item in enumerate(trace)
        if switch_index < index < first_pointer_revoke
        and item.get("event") == "input_submit"
        and item.get("kind") in (1, 2, 3)
        and item.get("status") == "OK"
    ]
    devices = sorted({item["device"] for item in interleaved})
    checker.check(
        len(devices) == 2 and revoked_pointer in devices,
        f"two pointer sources did not submit interleaved input: {devices}",
    )
    for device in devices:
        kinds = {item["kind"] for item in interleaved if item["device"] == device}
        checker.check(
            {1, 2} <= kinds,
            f"pointer source {device} did not submit motion and a button press",
        )
        client_events = [
            item
            for item in xi_events(client, "XI_Motion")
            + xi_events(client, "XI_ButtonPress")
            + xi_events(client, "XI_ButtonRelease")
            if item["deviceid"] == device
        ]
        names = {item["name"] for item in client_events}
        checker.check(
            {"XI_Motion", "XI_ButtonPress"} <= names,
            f"pointer source {device} did not deliver XI2 motion and button press",
        )
        checker.check(
            all(item["sourceid"] == item["deviceid"] for item in client_events),
            f"pointer source {device} sourceid differs from its slave deviceid",
        )
    remaining = [item for item in devices if item != revoked_pointer]
    if remaining:
        survivor = remaining[0]
        after_revoke = [
            item
            for index, item in enumerate(trace)
            if index > first_pointer_revoke
            and item.get("event") == "input_submit"
            and item.get("kind") in (1, 2, 3)
            and item.get("device") == survivor
            and item.get("status") == "OK"
        ]
        checker.check(
            {1, 3} <= {item["kind"] for item in after_revoke},
            f"surviving pointer source {survivor} stopped submitting motion/release after revoke",
        )
        survivor_client = [
            item
            for item in xi_events(client, "XI_Motion")
            + xi_events(client, "XI_ButtonRelease")
            if item["deviceid"] == survivor
        ]
        checker.check(
            {"XI_Motion", "XI_ButtonRelease"}
            <= {item["name"] for item in survivor_client},
            f"surviving pointer source {survivor} did not deliver XI2 motion/release after revoke",
        )
        checker.check(
            not any(
                item.get("event") == "input_submit"
                and item.get("device") == revoked_pointer
                and index > first_pointer_revoke
                for index, item in enumerate(trace)
            ),
            f"revoked pointer source {revoked_pointer} kept submitting",
        )
    changed = events(client, "device_changed")
    sources = [
        item["sourceid"]
        for item in changed
        if item["deviceid"] == 2 and item["sourceid"] in devices
    ]
    checker.check(
        len(devices) == 2
        and sources.count(devices[0]) >= 2
        and devices[1] in sources,
        f"XI DeviceChanged did not report both pointer sources switching: {sources}",
    )
    first_two = [item["device"] for item in interleaved[:2]]
    checker.check(
        len(first_two) == 2 and first_two[0] != first_two[1],
        f"pointer sources were not interleaved in the host records: {first_two}",
    )
    regrant_index = next(
        (
            index
            for index, item in enumerate(trace)
            if index > first_pointer_revoke
            and item.get("event") == "input_grant"
            and item.get("role") == "pointer"
            and item.get("status") == "OK"
        ),
        None,
    )
    checker.check(
        regrant_index is not None,
        "revoked second pointer source was not regranted after the revoke",
    )
    if regrant_index is not None:
        regranted_pointer = trace[regrant_index]["device"]
        checker.check(
            regranted_pointer > revoked_pointer,
            "regranted second pointer source reused a retired grant ID",
        )
        regranted_submits = [
            item
            for item in trace[regrant_index + 1 :]
            if item.get("event") == "input_submit"
            and item.get("kind") in (1, 2, 3)
            and item.get("device") == regranted_pointer
            and item.get("status") == "OK"
        ]
        checker.check(
            {1, 2, 3} <= {item["kind"] for item in regranted_submits},
            f"regranted second pointer source {regranted_pointer} did not submit motion and buttons",
        )
        regranted_client = [
            item
            for item in xi_events(client, "XI_Motion")
            + xi_events(client, "XI_ButtonPress")
            + xi_events(client, "XI_ButtonRelease")
            if item["deviceid"] == regranted_pointer
        ]
        checker.check(
            {"XI_Motion", "XI_ButtonPress", "XI_ButtonRelease"}
            <= {item["name"] for item in regranted_client},
            f"regranted second pointer source {regranted_pointer} did not deliver XI2 motion and buttons",
        )
        checker.check(
            all(item["sourceid"] == item["deviceid"] for item in regranted_client),
            f"regranted second pointer source {regranted_pointer} sourceid differs from its deviceid",
        )
        checker.check(
            any(item["sourceid"] == regranted_pointer for item in changed),
            f"XI DeviceChanged did not report regranted pointer source {regranted_pointer}",
        )


def check_keymap_groups(checker, client):
    presses = [
        event
        for event in xi_events(client, "XI_KeyPress")
        if event["detail"] == 38
    ]
    checker.check(
        [(event["deviceid"], event["group"]) for event in presses]
        == [(5, 0), (5, 1), (5, 0), (5, 0), (5, 0), (10, 0), (10, 1), (13, 0),
            (17, 0)],
        "XI key press device/group sequence does not match the host group changes",
    )
    core_presses = [
        item for item in core_keys(client, "press") if item["keycode"] == 38
    ]
    texts = [item["text"] for item in core_presses]
    checker.check(
        texts == ["a", "q", "a", "a", "a", "a", "q", "a", "a"],
        f"core key symbols are {texts}",
    )
    # The same key must resolve through the host layout: group 1 yields q and
    # a real keymap replacement resets the group to 0 (a) for the same key.
    checker.check(
        core_presses[0]["xkb_group"] == 0
        and core_presses[1]["xkb_group"] == 1
        and core_presses[6]["xkb_group"] == 1
        and core_presses[7]["xkb_group"] == 0,
        "core key group tags do not follow the host layout/group changes",
    )
    modifier_press = [
        event
        for event in xi_events(client, "XI_KeyPress")
        if event["deviceid"] == 5 and event["detail"] == 50
    ]
    checker.check(
        len(modifier_press) == 1 and modifier_press[0]["group"] == 0,
        "Shift key down did not stay in the latched effective group without consuming it",
    )
    states = events(client, "xkb_state")
    observed = [
        (item["group"], item["locked_group"], item["latched_group"]) for item in states
    ]
    checker.check(
        (0, 0, 0) in observed
        and (1, 1, 0) in observed
        and (0, 1, 1) in observed
        and (1, 1, 0) in observed[observed.index((0, 1, 1)) + 1 :],
        f"XKB state transitions missing from {observed}",
    )


def check_revoke_and_barriers(checker, trace, client):
    hierarchy = events(client, "hierarchy")
    disabled = {
        info["deviceid"]
        for event in hierarchy
        for info in event["info"]
        if not info["enabled"]
    }
    active = set()
    retired = set()
    held = {}
    held_at_retire = {}
    for item in trace:
        event = item.get("event")
        if event == "input_grant" and item.get("status") == "OK":
            active.add(item["device"])
        elif event == "input_revoke" and item.get("status") == "OK":
            retired.add(item["device"])
            active.discard(item["device"])
            if held.get(item["device"]):
                held_at_retire.setdefault(item["device"], []).append(
                    set(held[item["device"]])
                )
        elif event == "seat" and item.get("active") is False:
            for device, snapshot in held.items():
                if snapshot:
                    held_at_retire.setdefault(device, []).append(set(snapshot))
            retired |= active
            active.clear()
        elif event == "input_submit" and item.get("status") == "OK":
            kind = item.get("kind")
            detail = item.get("detail", 0)
            device = item.get("device")
            if kind == 2:
                held.setdefault(device, set()).add(("button", detail))
            elif kind == 3:
                held.setdefault(device, set()).discard(("button", detail))
            elif kind == 4:
                held.setdefault(device, set()).add(("key", detail))
            elif kind == 5:
                held.setdefault(device, set()).discard(("key", detail))
            elif kind == 7:
                held.setdefault(device, set()).add(("touch", detail))
            elif kind == 9:
                held.setdefault(device, set()).discard(("touch", detail))
            if not held.get(device):
                held.pop(device, None)
    checker.check(
        retired <= disabled,
        f"retired slave IDs were not reported disabled: {sorted(retired - disabled)}",
    )
    first_disabled = {}
    for index, item in enumerate(client):
        if item.get("event") == "hierarchy":
            for info in item["info"]:
                if not info["enabled"] and info["deviceid"] not in first_disabled:
                    first_disabled[info["deviceid"]] = index
    release_names = {
        "button": "XI_ButtonRelease",
        "key": "XI_KeyRelease",
        "touch": "XI_TouchEnd",
    }
    for device in sorted(held_at_retire):
        disabled_at = first_disabled.get(device)
        checker.check(
            disabled_at is not None,
            f"slave {device} held input at retire but was never reported disabled",
        )
        for snapshot in held_at_retire[device]:
            for kind, detail in sorted(snapshot):
                matching = [
                    index
                    for index, item in enumerate(client)
                    if item.get("event") == "xi_event"
                    and item.get("name") == release_names[kind]
                    and item.get("deviceid") == device
                    and item.get("detail") == detail
                    and (disabled_at is None or index < disabled_at)
                ]
                checker.check(
                    bool(matching),
                    f"slave {device} held {kind} {detail} at retire without a client release before HierarchyChanged disabled",
                )
    routes = events(trace, "route")
    none_routes = [
        item
        for item in routes
        if item.get("kind") == "pointer" and item.get("to") == "none" and item.get("action") == 3
    ]
    checker.check(
        sorted(item["button"] for item in none_routes) == [1, 1, 3],
        "late pointer releases after revoke/lock/seat-switch were not isolated",
    )
    revokes = events(trace, "input_revoke")
    teardown = {(item["role"], item["device"]) for item in revokes}
    checker.check(
        {
            ("pointer", 4),
            ("touch", 6),
            ("pointer", 15),
            ("keyboard", 13),
            ("pointer", 12),
            ("pointer", 16),
            ("touch", 14),
            ("keyboard", 17),
        }
        <= teardown
        and all(item["status"] == "OK" for item in revokes),
        "device revocation did not cover every retired source generation",
    )
    seat = events(trace, "seat")
    active = [item["active"] for item in seat]
    checker.check(
        active == [True, False, True, False, True, False],
        f"seat activation sequence is {active}",
    )
    controls = events(trace, "host_control")
    commands = [item["command"] for item in controls]
    for command in (
        "input-set-group",
        "input-revoke",
        "input-regrant",
        "lock",
        "unlock",
        "seat-switch",
    ):
        checker.check(command in commands, f"host control {command} not recorded")
    phases = [item["name"] for item in events(trace, "phase")]
    checker.check(
        phases == ["lock", "unlock", "seat-switch"],
        f"phase boundaries are {phases}",
    )
    drops = events(trace, "input_drop")
    checker.check(
        any(item["kind"] == 5 and item["detail"] == 38 and item["reason"] == "orphaned"
            for item in drops),
        "late key release after seat switch was not dropped",
    )
    phase_pos = {}
    for index, item in enumerate(trace):
        if item.get("event") == "phase":
            phase_pos[item["name"]] = index
    lock_index = phase_pos.get("lock", 0)
    unlock_index = phase_pos.get("unlock", 0)
    switch_index = phase_pos.get("seat-switch", 0)
    locked_submits = [
        item for index, item in enumerate(trace)
        if index > lock_index and index < unlock_index
        and item.get("event") == "input_submit"
    ]
    checker.check(
        not locked_submits,
        f"input was submitted while locked: {locked_submits}",
    )
    status_tags = {}
    for index, item in enumerate(trace):
        if item.get("event") == "input_status" and item.get("tag"):
            status_tags[item["tag"]] = index
    for name, start_tag, end_tag, drop_kind in (
        ("late seat-switch", "late-switch-start", "late-switch-end", (3, 5)),
        ("late touch", "late-touch-start", "late-touch-end", (9,)),
    ):
        start = status_tags.get(start_tag)
        end = status_tags.get(end_tag)
        checker.check(
            start is not None and end is not None and start < end,
            f"{name} window markers are missing or out of order",
        )
        if start is None or end is None or start >= end:
            continue
        window = trace[start + 1 : end]
        submitted = [
            item for item in window if item.get("event") == "input_submit"
        ]
        checker.check(
            not submitted,
            f"{name} window accepted input from the previous generation: {submitted}",
        )
        checker.check(
            any(
                item.get("event") == "input_drop"
                and item.get("kind") in drop_kind
                and item.get("reason") == "orphaned"
                for item in window
            ),
            f"{name} window did not record the expected orphaned drop",
        )
    switch_end = status_tags.get("late-switch-end")
    if switch_end is not None:
        switch_barrier = 0
        for index in range(switch_index - 1, -1, -1):
            item = trace[index]
            if item.get("event") == "seat" and item.get("active") is False:
                switch_barrier = index
                break
        switch_grants = {
            item["device"]
            for item in trace[switch_barrier:switch_end]
            if item.get("event") == "input_grant"
            and item.get("status") == "OK"
        }
        first_after = next(
            (
                item
                for item in trace[switch_end + 1 :]
                if item.get("event") == "input_submit"
            ),
            None,
        )
        checker.check(
            first_after is not None
            and first_after.get("device") in switch_grants,
            f"first input after the late window was not a new-generation grant: {first_after}",
        )
    # Across each barrier the previous generation's IDs are retired: no submit
    # may occur between deactivate and the new grants, and until the next
    # barrier every submitted record must belong to the freshly granted IDs.
    for phase_name, phase_index in (("lock", lock_index), ("seat-switch", switch_index)):
        barrier = 0
        for index in range(phase_index - 1, -1, -1):
            item = trace[index]
            if item.get("event") == "seat" and item.get("active") is False:
                barrier = index
                break
        segment_end = len(trace)
        for index in range(phase_index + 1, len(trace)):
            item = trace[index]
            if item.get("event") == "seat" and item.get("active") is False:
                segment_end = index
                break
        granted = {
            item["device"]
            for item in trace[barrier:segment_end]
            if item.get("event") == "input_grant"
        }
        between = [
            item
            for item in trace[barrier:phase_index]
            if item.get("event") == "input_submit"
        ]
        checker.check(
            not between,
            f"input was submitted inside the {phase_name} barrier: {between}",
        )
        stale = [
            item
            for item in trace[phase_index + 1 : segment_end]
            if item.get("event") == "input_submit"
            and item.get("kind") in (1, 2, 3, 4, 5, 6, 7, 8, 9, 12)
            and item.get("device") not in granted
            and item.get("device") != 0
        ]
        checker.check(
            not stale,
            f"{phase_name} accepted retired-generation input: {stale}",
        )
    # Late releases are consumed by the old generation's orphaned tracking.
    checker.check(
        any(item.get("kind") == 3 and item.get("reason") == "orphaned"
            for item in drops),
        "late pointer release after seat switch was not dropped as orphaned",
    )


def check_wire(checker, path, client, trace):
    ge_types, core_types, core_by_conn = parse_wire(path)
    for evtype, label in (
        (4, "XI_ButtonPress"),
        (6, "XI_Motion"),
        (11, "XI_HierarchyChanged"),
        (18, "XI_TouchBegin"),
        (19, "XI_TouchUpdate"),
        (20, "XI_TouchEnd"),
    ):
        checker.check(evtype in ge_types, f"wire has no GenericEvent {label}")
    # The second Xlib connection subscribes to core pointer events, so its
    # wire data proves the "no core Motion for scroll" rule is tested on a
    # connection that actually asked for pointer events.
    conn_core = core_by_conn.get("1", [])
    checker.check(
        6 in conn_core and 4 in conn_core,
        "core connection did not subscribe to pointer events",
    )
    checker.check(
        6 in conn_core and 4 in conn_core and 5 in conn_core,
        "core connection did not observe core pointer events for its subscription",
    )
    core_pointer = events(client, "core_pointer")
    checker.check(
        any(item["type"] == "MotionNotify" for item in core_pointer)
        and any(item["type"] == "ButtonPress" for item in core_pointer),
        "core pointer subscription did not observe pointer events",
    )
    checker.check(
        2 in core_types and 3 in core_types,
        "core connection did not receive core KeyPress/KeyRelease",
    )
    scroll_times = {
        item["t_ms"]
        for item in events(trace, "input_submit")
        if item.get("kind") == 6 and item.get("status") == "OK"
    }
    motion_submits = {
        item["t_ms"]
        for item in events(trace, "input_submit")
        if item.get("kind") == 1 and item.get("status") == "OK"
    }
    core_motions = {
        item["t_ms"]
        for item in core_pointer
        if item["type"] == "MotionNotify"
    }
    checker.check(
        not (core_motions & scroll_times),
        "scroll produced a core MotionNotify on the subscribed connection",
    )
    checker.check(
        len(core_motions) == len(motion_submits),
        "core MotionNotify count differs from the host motion submissions",
    )
    checker.check(
        len(ge_types) >= 40,
        f"wire has only {len(ge_types)} GenericEvents",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--trace", required=True)
    parser.add_argument("--client-log", required=True)
    parser.add_argument("--driver-log", required=True)
    parser.add_argument("--wire-log", required=True)
    parser.add_argument("--native-log", required=True)
    args = parser.parse_args()

    trace = load_jsonl(args.trace)
    client = load_jsonl(args.client_log)
    driver = load_jsonl(args.driver_log)
    native = load_jsonl(args.native_log)

    checker = Checker()
    check_capability(checker, trace)
    check_grants(checker, trace)
    check_client_devices(checker, client)
    check_scroll(checker, trace, client, driver, native)
    check_touch(checker, trace, client)
    check_pointer_routing(checker, trace, client)
    check_keymap_groups(checker, client)
    check_revoke_and_barriers(checker, trace, client)
    check_wire(checker, args.wire_log, client, trace)
    checker.require()


if __name__ == "__main__":
    main()

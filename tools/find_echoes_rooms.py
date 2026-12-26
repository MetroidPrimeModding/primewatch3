#!/usr/bin/env python3
"""Lists the Echoes rooms holding the objects docs/echoes-entities.md needs dumps of.

usage: find_echoes_rooms.py <PrimeWorldEditor Echoes project dir> [object type ...]

Needs liblzo2. Object types are SCLY four character codes, such as SPBT.
"""

import ctypes
import re
import struct
import sys
import zlib
from collections import defaultdict
from pathlib import Path

# Class in the doc -> the room objects that create it. Projectiles and the like may also be made
# at runtime by objects not listed here.
TARGETS = {
    "CWallCrawler": ["KRAL", "PARA", "WLWK", "PILB", "OCTS"],
    "CMetroid": ["MTDA"],
    "CElitePirate": ["EPRT"],
    "CGunTurretBase": ["GNTB"],
    "CSporbTop": ["SPBT"],
    "CSporbProjectile": ["SPBP"],
    "CSporbNeedle": ["SPBN"],
    "CDarkSamus": ["DRKS"],
    "CBoostBallGuardian (made by CIngBoostBallGuardian)": ["IBBG"],
    "CScriptDestructibleBarrier": ["DBAR"],
    "CMinorIng": ["MNNG"],
    "CScriptDamageableTriggerOrientated": ["DTRO"],
    "CScriptSpecialFunction (HUDTarget)": ["SPFN"],
    "CScriptSpiderBallAttractionSurface": ["BALS"],
    "CScriptPlayerTurret": ["PLRT"],
}

EDITOR_PROPERTIES = 0x255A4580
NAME = 0x494E414D
ACTIVE = 0x41435456
SPECIAL_FUNCTION = 0x95F8D644
HUD_TARGET = 0x1A


class Reader:
    def __init__(self, data, pos=0):
        self.data = data
        self.pos = pos

    def bytes(self, n):
        out = self.data[self.pos : self.pos + n]
        if len(out) != n:
            raise ValueError("unexpected end of data")
        self.pos += n
        return out

    def u8(self):
        return self.bytes(1)[0]

    def u16(self):
        return struct.unpack(">H", self.bytes(2))[0]

    def u32(self):
        return struct.unpack(">I", self.bytes(4))[0]

    def cstr(self):
        end = self.data.index(b"\0", self.pos)
        return self.bytes(end + 1 - self.pos)[:-1].decode("utf-8", "replace")

    # Not `r.pos += r.u32()`, which reads pos before u32() advances it.
    def skip(self, n):
        self.pos += n

    def align(self, n):
        self.pos = (self.pos + n - 1) // n * n


lzo = ctypes.CDLL("liblzo2.so.2")


def decompress_segments(src, size):
    r = Reader(src)
    out = bytearray()
    while r.pos < len(src) and len(out) < size:
        length = struct.unpack(">h", r.bytes(2))[0]
        if length < 0:
            out += r.bytes(-length)
            continue
        chunk = r.bytes(length)
        if chunk[:2] in (b"\x78\xda", b"\x78\x9c", b"\x78\x01"):
            out += zlib.decompress(chunk)
            continue
        dst = ctypes.create_string_buffer(size - len(out))
        dst_len = ctypes.c_size_t(len(dst))
        err = lzo.lzo1x_decompress_safe(
            chunk, ctypes.c_size_t(len(chunk)), dst, ctypes.byref(dst_len), None
        )
        if err:
            raise ValueError(f"LZO error {err}")
        out += dst.raw[: dst_len.value]
    if len(out) != size:
        raise ValueError("bad decompressed size")
    return bytes(out)


def area_sections(data):
    r = Reader(data)
    if r.u32() != 0xDEADBEEF or r.u32() != 0x19:
        raise ValueError("not an Echoes MREA")
    r.pos += 48 + 4
    num_layers, num_blocks = r.u32(), r.u32()
    _geometry, scly, scgn = r.u32(), r.u32(), r.u32()
    r.pos += 8 * 4
    num_clusters = r.u32()
    r.align(32)
    sizes = [r.u32() for _ in range(num_blocks)]
    r.align(32)
    clusters = [(r.u32(), r.u32(), r.u32(), r.u32()) for _ in range(num_clusters)]
    r.align(32)

    body = bytearray()
    for _buffer, size, compressed, _sections in clusters:
        if compressed:
            r.pos += -compressed % 32
            body += decompress_segments(r.bytes(compressed), size)
        else:
            body += r.bytes(size)

    starts = [sum(sizes[:i]) for i in range(num_blocks + 1)]
    section = lambda i: bytes(body[starts[i] : starts[i + 1]])
    return [section(scly + i) for i in range(num_layers)], section(scgn)


def properties(r):
    out = {}
    for _ in range(r.u16()):
        key, size = r.u32(), r.u16()
        out[key] = r.bytes(size)
    return out


def layer_objects(r):
    r.u8()
    for _ in range(r.u32()):
        kind = r.bytes(4).decode("ascii")
        obj = Reader(r.bytes(r.u16()))
        obj.u32()
        obj.skip(obj.u16() * 12 + 6)
        props = properties(obj)
        editor = properties(Reader(props.get(EDITOR_PROPERTIES, b"\0\0")))
        yield {
            "type": kind,
            "name": editor.get(NAME, b"").split(b"\0")[0].decode("utf-8", "replace"),
            "active": editor.get(ACTIVE, b"\1") != b"\0",
            "props": props,
        }


def area_objects(data):
    """Yields (layer index or None for generated objects, object)."""
    layers, generated = area_sections(data)
    for index, layer in enumerate(layers):
        r = Reader(layer)
        if r.bytes(4) != b"SCLY":
            raise ValueError("bad SCLY")
        r.pos += 5
        for obj in layer_objects(r):
            yield index, obj
    r = Reader(generated)
    if r.bytes(4) != b"SCGN":
        raise ValueError("bad SCGN")
    r.u8()
    for obj in layer_objects(r):
        yield None, obj


def resource_paths(project):
    """Asset ID -> cooked file, from the editor's resource database."""
    database = (project / "ResourceDatabaseCache.bin").read_bytes()
    paths = {}
    for match in re.finditer(rb"(?=(.{4})(MREA|STRG)\0\0\0.(\0\0\0.))", database, re.DOTALL):
        asset, kind = struct.unpack(">I", match[1])[0], match[2].decode()
        r = Reader(database, match.start(3))
        try:
            name = r.bytes(r.u32()).decode()
            folder = r.bytes(r.u32()).decode()
        except (ValueError, UnicodeDecodeError):
            continue
        path = project / "Resources" / folder / f"{name}.{kind}"
        if path.is_file():
            paths[asset] = path
    return paths


def english_string(path):
    if path is None:
        return None
    r = Reader(path.read_bytes())
    if r.u32() != 0x87654321 or r.u32() != 1:
        return None
    languages, _strings = r.u32(), r.u32()
    table = [(r.bytes(4), r.u32(), r.u32()) for _ in range(languages)]
    _names, names_size = r.u32(), r.u32()
    r.skip(names_size)
    base = r.pos
    for language, offset, _size in table:
        if language == b"ENGL":
            block = base + offset
            start = block + struct.unpack_from(">I", r.data, block)[0]
            end = start
            while r.data[end : end + 2] != b"\0\0":
                end += 2
            return r.data[start:end].decode("utf-16-be")
    return None


def worlds(project, paths):
    """Yields (world name, areas) for each MLVL."""
    for mlvl in sorted((project / "Resources").rglob("*.MLVL")):
        r = Reader(mlvl.read_bytes())
        if r.u32() != 0xDEAFBABE or r.u32() != 0x17:
            continue
        world = english_string(paths.get(r.u32())) or mlvl.stem.strip("!")
        r.pos += 4 * 4
        areas = []
        for _ in range(r.u32()):
            area = {"name": english_string(paths.get(r.u32()))}
            r.pos += 48 + 24
            area["mrea"] = paths.get(r.u32())
            r.u32()
            r.skip(r.u32() * 2)
            r.pos += 4
            r.skip(r.u32() * 8)
            r.skip(r.u32() * 4)
            for _ in range(r.u32()):
                r.skip(r.u32() * 8)
                r.skip(r.u32() * 12)
            for _ in range(r.u32()):
                r.cstr()
            r.skip(r.u32() * 4)
            area["internal"] = r.cstr()
            areas.append(area)
        r.pos += 4 + 5 + 4
        for area in areas:
            count = r.u32()
            flags = (r.u32() << 32) | r.u32()
            area["layers"] = [{"active": bool(flags >> i & 1)} for i in range(count)]
        r.u32()
        for area in areas:
            for layer in area["layers"]:
                layer["name"] = r.cstr()
        yield world, areas


def wanted(obj):
    if obj["type"] == "SPFN":
        value = obj["props"].get(SPECIAL_FUNCTION)
        return value is not None and int.from_bytes(value, "big") == HUD_TARGET
    return True


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    project = Path(sys.argv[1])
    targets = {code: [code] for code in sys.argv[2:]} or TARGETS
    codes = {code for group in targets.values() for code in group}

    # code -> (world, room) -> (layer, active by default) -> object names
    found = defaultdict(lambda: defaultdict(lambda: defaultdict(list)))
    rooms = 0
    for world, areas in worlds(project, resource_paths(project)):
        for area in areas:
            if area["mrea"] is None:
                print(f"warning: no MREA for {world} / {area['internal']}", file=sys.stderr)
                continue
            rooms += 1
            room = f"{area['name'] or '?'} [{area['internal']}]"
            for index, obj in area_objects(area["mrea"].read_bytes()):
                if obj["type"] not in codes or not wanted(obj):
                    continue
                if index is None:
                    layer = ("generated objects", True)
                else:
                    layer = (area["layers"][index]["name"], area["layers"][index]["active"])
                found[obj["type"]][world, room][layer].append((obj["name"], obj["active"]))

    print(f"searched {rooms} rooms")
    for target, group in targets.items():
        print(f"\n== {target}")
        matches = [(key, code, layers) for code in group for key, layers in found[code].items()]
        if not matches:
            print("  none")
        # Single player before multiplayer, then rooms that need no layer or object switched on.
        matches.sort(
            key=lambda m: (
                "multi" in m[0][0].lower(),
                not any(on and any(a for _, a in objs) for (_, on), objs in m[2].items()),
                m[0],
            )
        )
        for (world, room), code, layers in matches:
            print(f"  {world}: {room}")
            for (layer, on), objs in layers.items():
                inactive = sum(not active for _, active in objs)
                notes = [] if on else ["layer off by default"]
                if inactive:
                    notes.append(f"{inactive} start inactive")
                names = ", ".join(sorted({name for name, _ in objs}))
                note = f" ({'; '.join(notes)})" if notes else ""
                print(f"      {len(objs)}x {code} on {layer}{note}: {names}")


if __name__ == "__main__":
    main()

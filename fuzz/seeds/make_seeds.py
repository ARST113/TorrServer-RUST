#!/usr/bin/env python3
"""Write the committed seed inputs for the `container` and `range` fuzz targets.

Run from the repo root: python3 fuzz/seeds/make_seeds.py
The files are small and deterministic; the libFuzzer corpus (fuzz/corpus/,
ignored by git) grows from them.
"""
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))


def write(target, name, data):
    d = os.path.join(HERE, target)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, name), "wb") as f:
        f.write(data)


# container: 8-byte LE claimed length, 2-byte LE resident count, then the body.
def container(name, body, resident=None, claimed=None):
    resident = len(body) if resident is None else resident
    claimed = len(body) if claimed is None else claimed
    write("container", name, struct.pack("<QH", claimed, min(resident, 0xFFFF)) + body)


def el(ident, body):
    """An EBML element with an 8-byte size."""
    return bytes(ident) + b"\x01" + len(body).to_bytes(8, "big")[1:] + body


def mkv(info, before_info=b""):
    head = el(b"\x1a\x45\xdf\xa3", el(b"\x42\x82", b"matroska"))
    seg = before_info + el(b"\x15\x49\xa9\x66", info) + el(b"\x1f\x43\xb6\x75", bytes(64))
    return head + el(b"\x18\x53\x80\x67", seg)


def box(kind, body):
    return struct.pack(">I", len(body) + 8) + kind + body


def mvhd_v0(timescale, duration):
    return box(b"mvhd", b"\0\0\0\0" + bytes(8) + struct.pack(">II", timescale, duration) + bytes(80))


def mvhd_v1(timescale, duration):
    return box(b"mvhd", b"\1\0\0\0" + bytes(16) + struct.pack(">IQ", timescale, duration) + bytes(80))


ftyp = box(b"ftyp", b"isom\0\0\0\0isomavc1")
mkv_f64 = mkv(el(b"\x44\x89", struct.pack(">d", 5_400_000.0)), el(b"\xec", bytes(32)))
mkv_scaled = mkv(
    el(b"\x2a\xd7\xb1", struct.pack(">I", 10_000_000))
    + el(b"\x4d\x80", b"muxer")
    + el(b"\x44\x89", struct.pack(">f", 360_000.0))
)
mp4_head = ftyp + box(b"moov", mvhd_v0(600, 600 * 3723)) + box(b"mdat", bytes(256))
mp4_tail = ftyp + box(b"mdat", bytes(512)) + box(b"moov", mvhd_v1(90_000, 90_000 * 7200))

# A SeekHead whose entries put the Cues (and Tags after them) past the body.
seek_head = el(
    b"\x11\x4d\x9b\x74",
    el(b"\x4d\xbb", el(b"\x53\xab", b"\x1c\x53\xbb\x6b") + el(b"\x53\xac", struct.pack(">I", 1 << 20)))
    + el(b"\x4d\xbb", el(b"\x53\xab", b"\x12\x54\xc3\x67") + el(b"\x53\xac", struct.pack(">I", 3 << 19))),
)
# A live-muxed Segment of unknown size, so the Cues may lie past the body.
mkv_cues = (
    el(b"\x1a\x45\xdf\xa3", el(b"\x42\x82", b"matroska"))
    + b"\x18\x53\x80\x67\xff"
    + seek_head
    + el(b"\x15\x49\xa9\x66", el(b"\x44\x89", struct.pack(">d", 5_400_000.0)))
    + el(b"\x1f\x43\xb6\x75", bytes(64))
)

container("mkv_f64", mkv_f64)
container("mkv_seek_head_cues", mkv_cues, claimed=2 << 20)
container("mkv_scaled_f32", mkv_scaled)
container("mkv_partial", mkv_f64, resident=20)
container("mp4_moov_first", mp4_head)
container("mp4_moov_last", mp4_tail)
container("mp4_tail_not_resident", mp4_tail, resident=len(ftyp) + 16)
container("mp4_claimed_longer", mp4_head, claimed=1 << 40)
container("not_media", b"RIFF\0\0\0\0AVI LIST")


# range: 8-byte LE representation length, then the header value.
def rng(name, length, header):
    write("range", name, struct.pack("<Q", length) + header.encode())


rng("simple", 1000, "bytes=0-99")
rng("open_ended", 1000, "bytes=500-")
rng("suffix", 1000, "bytes=-200")
rng("merged", 1000, "bytes=0-9, 10-19,5-30")
rng("disjoint", 1000, "bytes=0-9,100-109")
rng("unsatisfiable", 1000, "bytes=2000-3000")
rng("inverted", 1000, "bytes=9-1")
rng("empty_body", 0, "bytes=-5")
rng("huge", (1 << 64) - 1, "bytes=18446744073709551614-")
rng("other_unit", 1000, "items=0-1")

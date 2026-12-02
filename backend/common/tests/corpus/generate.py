#!/usr/bin/env python3
"""Writes the test corpus: every photo and video the tests read.

Run it by hand from anywhere, after changing a case:

    python3 backend/common/tests/corpus/generate.py

It needs `vips`, `exiftool` and `ffmpeg` on the PATH. Its output is committed, so the
tests never need those tools, and encoder versions may change the bytes but never what a
file holds. Everything is generated: no real photo or video, no real thumbnail, no vendor
ICC profile (libvips' built-in ones are CC0). A real device only gives its tags and
segment layout, with made-up dates and no GPS, serials or names.

- `../fixtures/`: photos, each within 128 KiB, since `cargo fuzz` seeds from that folder
  with `-max_len=131072`.
- `large/`: photos whose layout does not fit a seed.
- `videos/`: MP4 and MOV files, kept out of the seeds until the reader reads them.
"""

import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE.parent / "fixtures"
LARGE = HERE / "large"
VIDEOS = HERE / "videos"
MAX_SEED = 128 * 1024

# The one made-up capture date every dated case uses.
DATE = "2024:06:15 14:30:05"


def run(*command: str) -> None:
    done = subprocess.run(command, capture_output=True, text=True, env={**os.environ, "VIPS_WARNING": "0", "LC_ALL": "C"})
    if done.returncode != 0:
        sys.exit(f"{' '.join(command)} failed:\n{done.stderr}")


# Pixels


def ppm(path: Path, width: int, height: int, blue: int) -> Path:
    """A gradient that differs in every corner, so a wrong rotation shows."""
    rows = bytearray()
    for y in range(height):
        for x in range(width):
            rows += bytes((255 * x // max(width - 1, 1), 255 * y // max(height - 1, 1), blue))
    path.write_bytes(f"P6\n{width} {height}\n255\n".encode() + rows)
    return path


def vips_save(work: Path, out: Path, width: int, height: int, options: str = "", blue: int = 128) -> bytes:
    """Saves a gradient with libvips, without metadata, and returns its bytes. Files
    that would otherwise hold the same bytes take another `blue`."""
    source = ppm(work / f"{width}x{height}-{blue}.ppm", width, height, blue)
    suffix = f"[{','.join(filter(None, ['keep=none', options]))}]"
    run("vips", "copy", str(source), f"{out}{suffix}")
    return out.read_bytes()


# EXIF (TIFF) blocks, written byte by byte so any layout or value can be made

BYTE, ASCII, SHORT, LONG, RATIONAL, UNDEFINED, SRATIONAL = 1, 2, 3, 4, 5, 7, 10
IFD = "ifd"  # an entry pointing to a sub-directory (ExifIFD, GPS, Interop)

EXIF_IFD, GPS_IFD, INTEROP_IFD = 0x8769, 0x8825, 0xA005


def encode(order: str, kind: int, value) -> tuple[int, bytes]:
    """The count and the bytes of one entry's value."""
    if kind == ASCII:
        data = value if isinstance(value, bytes) else value.encode("latin-1") + b"\0"
        return len(data), data
    if kind in (BYTE, UNDEFINED):
        return len(value), bytes(value)
    if kind in (SHORT, LONG):
        letter = "H" if kind == SHORT else "I"
        return len(value), struct.pack(order + letter * len(value), *value)
    letter = "I" if kind == RATIONAL else "i"
    flat = [part for pair in value for part in pair]
    return len(value), struct.pack(order + letter * len(flat), *flat)


def directory(order: str, entries: list, start: int) -> bytearray:
    """One IFD at `start` (from the TIFF header) with its values and sub-directories after
    it, in the order given, and 0 as its next-IFD offset."""
    table_len = 2 + 12 * len(entries) + 4
    data = bytearray()
    rows = []
    for tag, kind, value in entries:
        if kind == IFD:
            rows.append([tag, LONG, 1, None, value])
            continue
        count, raw = encode(order, kind, value)
        if len(raw) <= 4:
            field = raw.ljust(4, b"\0")
        else:
            field = struct.pack(order + "I", start + table_len + len(data))
            data += raw
            if len(data) % 2:
                data += b"\0"
        rows.append([tag, kind, count, field, None])
    position = start + table_len + len(data)
    children = bytearray()
    for row in rows:
        if row[4] is not None:
            child = directory(order, row[4], position)
            row[3] = struct.pack(order + "I", position)
            children += child
            position += len(child)
    table = struct.pack(order + "H", len(entries))
    for tag, kind, count, field, _ in rows:
        table += struct.pack(order + "HHI", tag, kind, count) + field
    table += struct.pack(order + "I", 0)
    return bytearray(table) + data + children


def tiff(order: str, ifd0: list, ifd1: list | None = None, thumbnail: bytes = b"", loop: bool = False) -> bytes:
    """A TIFF block: IFD 0, then IFD 1 with a JPEG thumbnail after it when given.
    `loop` points IFD 0's next-IFD offset back at itself."""
    header = (b"II" if order == "<" else b"MM") + struct.pack(order + "HI", 42, 8)
    block = bytearray(header) + directory(order, ifd0, 8)
    next_offset = 2 + 12 * len(ifd0)  # in IFD 0, from its start at 8
    if loop:
        block[8 + next_offset : 8 + next_offset + 4] = struct.pack(order + "I", 8)
    elif ifd1 is not None:
        start = len(block)
        block[8 + next_offset : 8 + next_offset + 4] = struct.pack(order + "I", start)
        entries = ifd1 + [(0x0201, LONG, [0]), (0x0202, LONG, [len(thumbnail)])]
        size = len(directory(order, entries, start))
        entries[-2] = (0x0201, LONG, [start + size])
        block += directory(order, entries, start) + thumbnail
    return bytes(block)


# JPEG segments


def segment(marker: int, body: bytes) -> bytes:
    assert len(body) + 2 <= 0xFFFF, f"segment of {len(body)} bytes"
    return bytes((0xFF, marker)) + struct.pack(">H", len(body) + 2) + body


def image_segments(jpeg: bytes) -> bytes:
    """A JPEG from its first segment that is not APPn or COM to its end: what is left
    to put after new metadata segments."""
    assert jpeg[:2] == b"\xff\xd8", "a JPEG"
    position = 2
    while True:
        marker = jpeg[position + 1]
        if 0xE0 <= marker <= 0xEF or marker == 0xFE:
            (length,) = struct.unpack(">H", jpeg[position + 2 : position + 4])
            position += 2 + length
        else:
            return jpeg[position:]


def exif_segment(block: bytes) -> bytes:
    return segment(0xE1, b"Exif\0\0" + block)


def jpeg_with(base: bytes, segments: list[bytes]) -> bytes:
    """`base`'s image data after the given segments, its own APPn dropped."""
    return b"\xff\xd8" + b"".join(segments) + image_segments(base)


def icc_segment(work: Path, profile: str) -> bytes:
    """The APP2 ICC profile segment of one of libvips' built-in (CC0) profiles."""
    jpeg = vips_save(work, work / f"icc-{profile}.jpg", 4, 4, f"keep=icc,profile={profile}")
    position = 2
    while True:
        marker = jpeg[position + 1]
        (length,) = struct.unpack(">H", jpeg[position + 2 : position + 4])
        body = jpeg[position + 4 : position + 2 + length]
        if marker == 0xE2 and body.startswith(b"ICC_PROFILE\0"):
            return segment(0xE2, body)
        position += 2 + length


# Tags shared by the cases


def ascii(tag: int, text) -> tuple:
    return (tag, ASCII, text)


def dated(offset_original: str | None = None, offset: str | None = None, subsec: str | None = None) -> list:
    entries = [(0x9000, UNDEFINED, b"0232"), ascii(0x9003, DATE)]
    if offset is not None:
        entries.append(ascii(0x9010, offset))
    if offset_original is not None:
        entries.append(ascii(0x9011, offset_original))
    if subsec is not None:
        entries.append(ascii(0x9291, subsec))
    return entries


def camera(make: str, model: str) -> list:
    return [ascii(0x010F, make), ascii(0x0110, model)]


def orientation(value: int) -> tuple:
    return (0x0112, SHORT, [value])


# Cases written with exiftool (standard tags on standard files)


def exiftool(path: Path, *arguments: str) -> None:
    run("exiftool", "-q", "-overwrite_original", *arguments, str(path))


def standard_photos(work: Path) -> None:
    for name, options in [
        ("plain.jpg", ""),
        ("progressive.jpg", "interlace"),
        ("plain.png", ""),
        ("lossy.webp", ""),
        ("lossless.webp", "lossless"),
    ]:
        vips_save(work, FIXTURES / name, 7, 5, options)
    for name, options in [
        ("rotated-plain.jpg", ""),
        ("rotated-plain.png", ""),
        ("rotated-lossy.webp", ""),
        ("rotated-lossless.webp", "lossless"),
    ]:
        vips_save(work, FIXTURES / name, 7, 5, options)
        exiftool(FIXTURES / name, "-n", "-Orientation=6")
    for value in range(1, 9):
        name = f"orientation-{value}.jpg"
        vips_save(work, FIXTURES / name, 7, 5, blue=64)
        exiftool(FIXTURES / name, "-n", f"-Orientation={value}")

    canon = [
        "-Make=Canon",
        "-Model=Canon EOS R5",
        "-n",
        "-Orientation=1",
        f"-DateTimeOriginal={DATE}",
        "-SubSecTimeOriginal=25",
        "-OffsetTimeOriginal=+02:00",
        "-OffsetTime=+05:00",
        "-GPSLatitude=40.4168",
        "-GPSLatitudeRef=N",
        "-GPSLongitude=3.7038",
        "-GPSLongitudeRef=W",
    ]
    for name in ["full-exif.jpg", "full-exif.webp"]:
        vips_save(work, FIXTURES / name, 7, 5)
        exiftool(FIXTURES / name, *canon)
    vips_save(work, FIXTURES / "offset-fallback.jpg", 7, 5)
    exiftool(FIXTURES / "offset-fallback.jpg", f"-DateTimeOriginal={DATE}", "-OffsetTime=+05:00")

    # Made-up cameras: Apple writes big-endian EXIF, Sony little-endian, and Nikon's
    # model repeats a make it shortens.
    brands = [
        ("apple-iphone-15-pro.jpg", "Big-endian", ["-Make=Apple", "-Model=iPhone 15 Pro", "-n", "-Orientation=6", "-SubSecTimeOriginal=123", "-OffsetTimeOriginal=-04:00"]),
        ("nikon-d850.jpg", "Big-endian", ["-Make=NIKON CORPORATION", "-Model=NIKON D850", "-SubSecTimeOriginal=00"]),
        ("sony-ilce-7m4.jpg", "Little-endian", ["-Make=SONY", "-Model=ILCE-7M4", "-n", "-Orientation=8", "-OffsetTimeOriginal=+09:00"]),
    ]
    for name, order, tags in brands:
        vips_save(work, FIXTURES / name, 7, 5)
        exiftool(FIXTURES / name, f"-ExifByteOrder={order}", f"-DateTimeOriginal={DATE}", *tags)
    vips_save(work, FIXTURES / "no-date.jpg", 7, 5)
    exiftool(FIXTURES / "no-date.jpg", "-Make=Google", "-Model=Pixel 8")


# Cases written byte by byte (what exiftool refuses to write)


def odd_photos(work: Path) -> None:
    base = vips_save(work, work / "base.jpg", 7, 5)
    cases = {
        # OffsetTimeOriginal is not an offset, so OffsetTime takes its place.
        "offset-malformed.jpg": tiff("<", [(EXIF_IFD, IFD, dated(offset_original="   :  ", offset="+05:00"))]),
        # Neither offset is one: the date has no zone.
        "bad-offsets.jpg": tiff("<", [(EXIF_IFD, IFD, dated(offset_original="+99:99", offset="05:00"))]),
        # A GPS rational of 0/0 counts as absent; the rest is still read.
        "gps-zero-denominator.jpg": tiff(
            "<",
            camera("Canon", "Canon EOS R5")
            + [
                (EXIF_IFD, IFD, dated()),
                (GPS_IFD, IFD, [(0x0000, BYTE, b"\x02\x03\x00\x00"), ascii(0x0001, "N"), (0x0002, RATIONAL, [(0, 0), (0, 0), (0, 0)])]),
            ],
        ),
        # More entries than the reader takes: the metadata is unreadable, the size is not.
        "huge-ifd.jpg": tiff("<", [orientation(6)] + camera("Canon", "Canon EOS R5") + [(EXIF_IFD, IFD, dated())] + [(0xC000 + n, SHORT, [0]) for n in range(1001)]),
        # IFD 0 names itself as the next IFD.
        "looping-ifd.jpg": tiff("<", [orientation(6)] + camera("Canon", "Canon EOS R5") + [(EXIF_IFD, IFD, dated())], loop=True),
    }
    for name, block in cases.items():
        (FIXTURES / name).write_bytes(jpeg_with(base, [exif_segment(block)]))


# Xiaomi POCO X8 Pro (tmp/corpus/README.md): Ultra HDR, vendor segments before the SOF


def xmp_segment(gain_map_length: int) -> bytes:
    packet = (
        '<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 5.1.2">'
        '<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">'
        '<rdf:Description rdf:about="" xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/"'
        ' xmlns:Container="http://ns.google.com/photos/1.0/container/"'
        ' xmlns:Item="http://ns.google.com/photos/1.0/container/item/" hdrgm:Version="1.0">'
        "<Container:Directory><rdf:Seq>"
        '<rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li>'
        f'<rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="GainMap" Item:Mime="image/jpeg" Item:Length="{gain_map_length}"/></rdf:li>'
        "</rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"
    )
    return segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0" + packet.encode())


def mpf_segment(primary_length: int, gain_map_length: int, tiff_position: int) -> bytes:
    """An MPF index of two images, the second right after the first; its offsets count
    from the MPF block's TIFF header, at `tiff_position` in the file."""
    entry = struct.pack("<IIIHH", 0x030000, primary_length, 0, 0, 0)
    entry += struct.pack("<IIIHH", 0, gain_map_length, primary_length - tiff_position, 0, 0)
    block = tiff("<", [(0xB000, UNDEFINED, b"0100"), (0xB001, LONG, [2]), (0xB002, UNDEFINED, entry)])
    return segment(0xE2, b"MPF\0" + block)


def fixed(text: str, length: int) -> bytes:
    """An ASCII value padded with NULs to the length a device writes."""
    return text.encode().ljust(length, b"\0")


def xiaomi(work: Path, width: int, height: int, vendor_sizes: list[int], algo_size: int) -> bytes:
    """A JPEG with the POCO X8 Pro's tags, in its order and types, its segment order and
    sizes, and filler for its blobs. `vendor_sizes` are the XMDD segments' data lengths."""
    base = vips_save(work, work / f"xiaomi-{width}.jpg", width, height, "Q=40")
    thumbnail = vips_save(work, work / "xiaomi-thumb.jpg", 64, 48)
    gain_map = vips_save(work, work / "gain-map.jpg", max(width // 4, 8), max(height // 4, 6), "Q=40")
    settings = json.dumps({"mirror": False, "sensorType": "rear", "Hdr": "auto", "OpMode": 36866, "AIScene": 0, "filterId": 66048, "ZoomMultiple": 1}, separators=(",", ":"))
    build = json.dumps({"buildDevice": "device", "customize": "", "cvLensName": "", "filterName": "", "zoomMultiple": 1}, separators=(",", ":"))
    maker_note = struct.pack("<H", 6) + b"".join(struct.pack("<HHII", tag, LONG, 1, 0) for tag in (1, 2, 3, 4, 5, 16)) + struct.pack("<I", 0)
    exif_ifd = [
        (0x9000, UNDEFINED, b"0220"),
        (0x9202, RATIONAL, [(116, 100)]),
        (0x9999, ASCII, fixed(settings, 132)),
        (0x889E, ASCII, fixed(build, 141)),
        (0x9204, SRATIONAL, [(0, 100)]),
        (0x8822, SHORT, [2]),
        (0xA001, SHORT, [0xFFFF]),
        (0x889A, BYTE, [0]),
        (0x9205, RATIONAL, [(116, 100)]),
        (0xA003, LONG, [height]),
        (0x9203, SRATIONAL, [(-36, 10)]),
        ascii(0x9003, DATE),
        (0xA000, UNDEFINED, b"0100"),
        ascii(0xA661, "163"),
        (0x927C, UNDEFINED, maker_note.ljust(204, b"\0")),
        ascii(0x9291, "069"),
        (0xA403, SHORT, [0]),
        (INTEROP_IFD, IFD, [ascii(0x0001, "R98"), (0x0002, UNDEFINED, b"0100")]),
        (0x8832, LONG, [0]),
        (0xA402, SHORT, [0]),
        (0x829A, RATIONAL, [(50_000_000, 1_000_000_000)]),
        ascii(0x9010, "-05:00"),
        (0x9209, SHORT, [16]),
        ascii(0x9290, "069"),
        (0x829D, RATIONAL, [(1500, 1000)]),
        (0xA002, LONG, [width]),
        (0x8827, SHORT, [3200]),
        (0x889F, BYTE, [255]),
        (0x9101, UNDEFINED, b"\x01\x02\x03\x00"),
        ascii(0x9012, "-05:00"),
        (0xA405, SHORT, [26]),
        ascii(0x9292, "069"),
        (0xA404, RATIONAL, [(100, 100)]),
        ascii(0x9004, DATE),
        (0x9201, SRATIONAL, [(4321, 1000)]),
        (0x9207, SHORT, [2]),
        (0x920A, RATIONAL, [(4950, 1000)]),
        (0x8895, SHORT, [0]),
        (0x8830, SHORT, [3]),
        ascii(0x9011, "-05:00"),
        (0xA406, SHORT, [0]),
        (0x9208, SHORT, [255]),
    ]
    ifd0 = [
        (0x9999, ASCII, fixed(settings, 132)),
        (0x889A, BYTE, [0]),
        (0x0101, LONG, [height]),
        ascii(0x010F, "Xiaomi"),
        orientation(1),
        ascii(0x0132, DATE),
        (0x011B, RATIONAL, [(72, 1)]),
        (0x011A, RATIONAL, [(72, 1)]),
        ascii(0x88A3, "{}"),
        (0x0100, LONG, [width]),
        ascii(0x0110, "POCO X8 Pro"),
        (0x0131, ASCII, fixed("MediaTek Camera Application", 32)),
        (0x010E, ASCII, fixed("", 32)),
        (0x0213, SHORT, [2]),
        (EXIF_IFD, IFD, exif_ifd),
        (0x0128, SHORT, [2]),
        (0x9A00, ASCII, fixed("POCO X8 Pro", 32)),
    ]
    ifd1 = [
        (0x011B, RATIONAL, [(72, 1)]),
        orientation(1),
        (0x0103, SHORT, [6]),
        (0x011A, RATIONAL, [(72, 1)]),
        ascii(0x0110, "POCO X8 Pro"),
        ascii(0x010F, "Xiaomi"),
        (0x0213, SHORT, [2]),
        (0x0128, SHORT, [2]),
        ascii(0x0132, DATE),
    ]
    customize = json.dumps({"110": "POCO X8 Pro", "889a": "0"}).encode()
    head = [
        exif_segment(tiff("<", ifd0, ifd1, thumbnail)),
        xmp_segment(len(gain_map)),
        icc_segment(work, "p3"),
        segment(0xE3, (b"ALGO_COMMON\0").ljust(algo_size, b"\0")),
        segment(0xE4, (b"XIAOMI_CUSTOMIZE\0\x01\x01" + customize).ljust(512, b"\0")),
    ]
    head += [segment(0xE2, (b"XMDD\0\x01\x02" + bytes((n,))).ljust(size, b"\0")) for n, size in enumerate(vendor_sizes)]
    head.append(segment(0xE2, b"urn:iso:std:iso:ts:21496:-1\0" + bytes(4)))
    # SOI, the segments before it, its marker and length, then "MPF\0".
    tiff_position = 2 + sum(len(part) for part in head) + 4 + 4
    primary_length = len(jpeg_with(base, head)) + len(mpf_segment(0, 0, 0))
    head.append(mpf_segment(primary_length, len(gain_map), tiff_position))
    primary = jpeg_with(base, head)
    assert len(primary) == primary_length, "the MPF sizes match"
    return primary + gain_map


def xiaomi_photos(work: Path) -> None:
    # The seed keeps every tag, segment type and the order, with small filler.
    (FIXTURES / "xiaomi-poco-x8-pro.jpg").write_bytes(xiaomi(work, 64, 48, [979, 4096, 4096, 2048], 1024))
    # The full layout: 37 XMDD segments, about 2.3 MB of APP2 before the SOF.
    sizes = [979] + [65_533] * 35 + [36_540]
    (LARGE / "xiaomi-poco-x8-pro.jpg").write_bytes(xiaomi(work, 4096, 3072, sizes, 15_502))


# Videos: a few frames, a keyframe every five, small enough for a seed


def ffmpeg(name: str, *arguments: str, inputs: tuple = ("testsrc2=size=64x48:rate=10:duration=2",), before: tuple = ()) -> None:
    command = ["ffmpeg", "-y", "-loglevel", "error"]
    for source in inputs:
        command += [*before, "-f", "lavfi", "-i", source]
    command += ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:v", "+bitexact", "-pix_fmt", "yuv420p", *arguments, str(VIDEOS / name)]
    run(*command)


H264 = ("-c:v", "libx264", "-preset", "veryslow", "-x264-params", "keyint=5:min-keyint=5:scenecut=0")


def videos() -> None:
    # A UTC creation_time in mvhd and no other date.
    ffmpeg("h264-utc-date.mp4", *H264, "-movflags", "+faststart", "-metadata", "creation_time=2024-06-15T12:30:05Z")
    # A phone's MOV: HEVC, the QuickTime local date with its offset, make and model.
    ffmpeg(
        "hevc-quicktime.mov",
        "-c:v", "libx265", "-tag:v", "hvc1", "-x265-params", "keyint=5:min-keyint=5:scenecut=0:log-level=error",
        "-movflags", "+faststart+use_metadata_tags",
        "-metadata", "com.apple.quicktime.creationdate=2024-06-15T14:30:05+0200",
        "-metadata", "com.apple.quicktime.make=Apple",
        "-metadata", "com.apple.quicktime.model=iPhone 15 Pro",
    )
    # What Playwright's Chromium plays: VP9 in MP4.
    ffmpeg("vp9.mp4", "-c:v", "libvpx-vp9", "-g", "5", "-b:v", "100k", "-movflags", "+faststart")
    # Coded 64 × 48 and turned 90° clockwise by its display matrix, as a phone held
    # upright writes it (ffmpeg's angle is counterclockwise; -noautorotate keeps the
    # pixels as coded).
    ffmpeg("rotated.mp4", *H264, "-movflags", "+faststart", before=("-noautorotate", "-display_rotation", "-90"))
    # No date anywhere.
    ffmpeg("no-date.mov", *H264, "-movflags", "+faststart")
    # moov after mdat, as ffmpeg writes it without faststart.
    ffmpeg("moov-at-end.mp4", *H264)
    # Two video tracks of different sizes.
    ffmpeg(
        "two-video-tracks.mp4", *H264, "-map", "0", "-map", "1", "-movflags", "+faststart",
        inputs=("testsrc2=size=64x48:rate=10:duration=2", "testsrc2=size=128x96:rate=10:duration=2"),
    )


def main() -> None:
    for tool in ["vips", "exiftool", "ffmpeg"]:
        if shutil.which(tool) is None:
            sys.exit(f"generate.py needs {tool}")
    for folder in [FIXTURES, LARGE, VIDEOS]:
        folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        standard_photos(work)
        odd_photos(work)
        xiaomi_photos(work)
    videos()
    for path in sorted([*FIXTURES.iterdir(), *VIDEOS.iterdir()]):
        assert path.stat().st_size <= MAX_SEED, f"{path.name} is over {MAX_SEED} bytes"


if __name__ == "__main__":
    main()

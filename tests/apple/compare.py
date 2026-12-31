"""Compare iOS CAR metadata, sheet links and CSI bytes against rules_applecross offline."""
import argparse
from contextlib import contextmanager
from collections import Counter
import hashlib
import json
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory


@contextmanager
def bitmap_decoder(path):
    if path is None:
        yield None
        return
    with subprocess.Popen([path.resolve(strict=True)], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        def decode(record):
            process.stdin.write(struct.pack("<I", len(record)))
            process.stdin.write(record)
            process.stdin.flush()
            size = process.stdout.read(4)
            if len(size) != 4:
                raise ValueError("Bitmap decoder stopped before returning a length")
            length, = struct.unpack("<I", size)
            pixels = process.stdout.read(length)
            if len(pixels) != length:
                raise ValueError("Incomplete bitmap")
            return hashlib.sha256(pixels).digest()

        try:
            yield decode
        finally:
            if process.poll() is None:
                process.stdin.write(bytes(4))
                process.stdin.flush()
        if process.wait():
            raise ValueError("Bitmap decoder failed")


def records(path, details=None, decode=None):
    data = path.read_bytes()
    if data[:8] != b"BOMStore":
        raise ValueError(f"Not a BOM: {path}")

    def number(offset):
        return struct.unpack_from(">I", data, offset)[0]

    def block(index):
        pos = number(16) + 4 + index * 8
        start, size = number(pos), number(pos + 4)
        if start + size > len(data):
            raise ValueError(f"Truncated block in {path}")
        return start

    tables = {}
    pos = number(24)
    count = number(pos)
    pos += 4
    for _ in range(count):
        size = data[pos + 4]
        tables[data[pos + 5:pos + 5 + size]] = block(number(pos))
        pos += 5 + size
    fmt = tables[b"KEYFORMAT"]
    n = struct.unpack_from("<I", data, fmt + 8)[0]
    attrs = struct.unpack_from(f"<{n}I", data, fmt + 12)
    tree = tables[b"RENDITIONS"]
    pos = block(number(tree + 8))
    visited = set()
    rows = Counter()
    while pos:
        if pos in visited:
            raise ValueError(f"Cyclic tree in {path}")
        visited.add(pos)
        leaf, count = struct.unpack_from(">HH", data, pos)
        if not leaf:
            pos = block(number(pos + 12))
            continue
        for i in range(count):
            at = pos + 12 + i * 8
            csi = block(number(at))
            if data[csi:csi + 4] != b"ISTC":
                raise ValueError(f"Invalid CSI in {path}")
            key = struct.unpack_from(f"<{n}H", data, block(number(at + 4)))
            selectors = tuple(sorted((a, v) for a, v in zip(attrs, key) if v))
            # Flags, width, height, scale, encoding, color space and layout.
            header = struct.unpack_from("<6I4xI", data, csi + 8)
            rows[selectors, header] += 1
            if details is not None:
                size = number(number(16) + 8 + number(at) * 8)
                raw = memoryview(data)[csi:csi + size]
                details["csi"][selectors, hashlib.sha256(raw).digest()] += 1
                if decode and header[-1] in (12, 1004) and bytes(raw[24:28]) in (b"BGRA", b" 8AG", b"WBGR"):
                    offset = 184 + struct.unpack_from("<I", raw, 168)[0]
                    if raw[offset:offset+4] != b"MLEC":
                        raise ValueError(f"Missing bitmap in {path} at {csi}")
                    try:
                        digest = decode(raw)
                    except (ValueError, OSError) as exc:
                        raise ValueError(f"Cannot decode {path} at {csi}") from exc
                    details["pixels"][selectors, header, digest] += 1
                    if struct.unpack_from("<I", raw, offset+8)[0] == 11:
                        details["deepmap2"][selectors, header, digest] += 1
                if header[-1] == 1003:
                    pos_tlv = 184
                    end = pos_tlv + struct.unpack_from("<I", raw, 168)[0]
                    while pos_tlv < end:
                        kind, length = struct.unpack_from("<II", raw, pos_tlv)
                        pos_tlv += 8
                        if pos_tlv + length > end or end > size:
                            raise ValueError(f"Truncated sheet link in {path}")
                        if kind == 1010:
                            link = bytes(raw[pos_tlv:pos_tlv + length])
                            if not link.startswith(b"KLNI"):
                                raise ValueError(f"Bad sheet link in {path}")
                            details["links"][selectors, link] += 1
                            break
                        pos_tlv += length
                    else:
                        raise ValueError(f"No sheet link in {path}")
        link = number(pos + 4)
        pos = block(link) if link else 0
    if rows.total() != number(tree + 16):
        raise ValueError(f"Incorrect record count in {path}")
    return rows


def compare(tool, checkout, decode=None):
    base = checkout / "tests" / "actool_catalog"
    for platform, target, version in [("sim", "iphonesimulator", "18.0"), ("device", "iphoneos", "16.0")]:
        for ref in sorted((base / "expected").glob(f"*/{platform}/Assets.car")):
            name = ref.parent.parent.name
            case = base / "cases" / name
            catalog = case / "Cat.xcassets"
            args = [tool, "--platform", target, "--minimum-deployment-target", version,
                    "--target-device", "iphone", "--target-device", "ipad",
                    "--output-format", "human-readable-text"]
            if platform == "device":
                args.append("--compress-pngs")
            icon = next(catalog.glob("*.appiconset"), None)
            if (case / "icon.txt").is_file():
                args.extend(["--app-icon", (case / "icon.txt").read_text().strip()])
            elif icon:
                args.extend(["--app-icon", icon.stem])
            fields = ["csi", "links"]
            if decode:
                fields.extend(["pixels", "deepmap2"])
            reference = {key: Counter() for key in fields}
            expected = records(ref, reference, decode)
            row = dict(platform=platform, case=name, expected=expected.total())
            with TemporaryDirectory() as tmp:
                out = Path(tmp)
                result = subprocess.run([*args, "--compile", out, "--output-partial-info-plist",
                                         out / "partial.plist", catalog], capture_output=True)
                if result.returncode:
                    row["error"] = result.stderr.decode(errors="replace").strip()
                else:
                    output = {key: Counter() for key in fields}
                    actual = records(out / "Assets.car", output, decode)
                    row["exact_car"] = ref.read_bytes() == (out / "Assets.car").read_bytes()
                    if decode:
                        row["exact_pixels"] = reference["pixels"] == output["pixels"]
                        row["different_pixels"] = [
                            dict(selectors=selectors, width=header[1], height=header[2],
                                 format=struct.pack("<I", header[4]).decode("ascii"))
                            for selectors, header, _ in (reference["pixels"] - output["pixels"]).elements()
                        ]
                    for key in reference:
                        row[key] = dict(expected=reference[key].total(), actual=output[key].total(),
                                        matching=(reference[key] & output[key]).total())
                    row.update(actual=actual.total(), matching=(expected & actual).total(),
                               exact_links=reference["links"] == output["links"],
                               exact_metadata=expected == actual)
            yield row


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tool", type=Path)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("--strict", action="store_true", help="Require byte-identical CSI records")
    parser.add_argument("--pixels", type=Path, metavar="DECODER", help="Compare uncompressed samples using the car-bitmap example")
    parser.add_argument("--expected-count", type=int, help="Require a complete reference corpus")
    args = parser.parse_args()
    with bitmap_decoder(args.pixels) as decode:
        results = list(compare(args.tool.resolve(strict=True), args.checkout.resolve(strict=True), decode))
    if not results:
        parser.error("No reference catalogs found")
    if args.expected_count is not None and len(results) != args.expected_count:
        parser.error(f"Found {len(results)} reference catalogs, expected {args.expected_count}")
    print(json.dumps(results, indent=2))
    failed = any(not row.get("exact_metadata") or not row.get("exact_links") or
                 (args.pixels and not row.get("exact_pixels")) or
                 (args.strict and row["csi"]["matching"] != row["expected"]) for row in results)
    raise SystemExit(int(failed))

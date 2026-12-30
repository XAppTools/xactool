"""Compare iOS CAR metadata with a local rules_applecross checkout. No network."""
import argparse
from collections import Counter
import json
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory


def records(path):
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
        link = number(pos + 4)
        pos = block(link) if link else 0
    if rows.total() != number(tree + 16):
        raise ValueError(f"Incorrect record count in {path}")
    return rows


def compare(tool, checkout):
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
            expected = records(ref)
            row = dict(platform=platform, case=name, expected=expected.total())
            with TemporaryDirectory() as tmp:
                out = Path(tmp)
                result = subprocess.run([*args, "--compile", out, "--output-partial-info-plist",
                                         out / "partial.plist", catalog], capture_output=True)
                if result.returncode:
                    row["error"] = result.stderr.decode(errors="replace").strip()
                else:
                    actual = records(out / "Assets.car")
                    row.update(actual=actual.total(), matching=(expected & actual).total(),
                               exact_metadata=expected == actual)
            yield row


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tool", type=Path)
    parser.add_argument("checkout", type=Path)
    args = parser.parse_args()
    results = list(compare(args.tool.resolve(strict=True), args.checkout.resolve(strict=True)))
    if not results:
        parser.error("No reference catalogs found")
    print(json.dumps(results, indent=2))
    raise SystemExit(int(any(not row.get("exact_metadata") for row in results)))

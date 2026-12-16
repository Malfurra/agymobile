#!/usr/bin/env python3
"""
Losslessly re-compresses all DEFLATED entries inside an unsigned Android APK
using 7-Zip ultra-DEFLATE (-mx=9 -mfb=258 -mpass=15) while strictly keeping
all STORED entries (resources.arsc, *.xz, *.br, *.zst, etc.) uncompressed so
zipalign -p 4 and Android 11+ APK verification succeed 100%.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import zipfile

FORCE_STORED_SUFFIXES = (".xz", ".br", ".zst")


def main() -> int:
    if len(sys.argv) != 2:
        print("Usage: recompress-apk.py <unsigned.apk>", file=sys.stderr)
        return 2

    apk_path = os.path.abspath(sys.argv[1])
    if not os.path.isfile(apk_path):
        print(f"APK not found: {apk_path}", file=sys.stderr)
        return 1

    before_size = os.path.getsize(apk_path)
    seven_zip = shutil.which("7z")

    with tempfile.TemporaryDirectory(prefix="singularity-apk-opt-") as tmp_dir:
        deflate_dir = os.path.join(tmp_dir, "deflate")
        os.makedirs(deflate_dir, exist_ok=True)
        out_apk = os.path.join(tmp_dir, "repacked.apk")

        stored_infos = []
        deflated_count = 0
        total_entries = 0

        with zipfile.ZipFile(apk_path, "r") as zin:
            for info in zin.infolist():
                if info.is_dir():
                    continue
                total_entries += 1
                name = info.filename
                must_store = (
                    info.compress_type == zipfile.ZIP_STORED
                    or name == "resources.arsc"
                    or name.lower().endswith(FORCE_STORED_SUFFIXES)
                )
                if must_store:
                    stored_infos.append((info, zin.read(name)))
                else:
                    deflated_count += 1
                    dest = os.path.join(deflate_dir, *name.split("/"))
                    os.makedirs(os.path.dirname(dest), exist_ok=True)
                    with open(dest, "wb") as f:
                        f.write(zin.read(name))

        if deflated_count > 0:
            if seven_zip:
                top_items = sorted(os.listdir(deflate_dir))
                subprocess.run(
                    [seven_zip, "a", "-tzip", "-mx=9", "-mfb=258", "-mpass=15", out_apk, *top_items],
                    cwd=deflate_dir,
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
            else:
                with zipfile.ZipFile(out_apk, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zout:
                    for root, _, files in os.walk(deflate_dir):
                        for fn in sorted(files):
                            full = os.path.join(root, fn)
                            rel = os.path.relpath(full, deflate_dir).replace("\\", "/")
                            zout.write(full, rel)
        else:
            with zipfile.ZipFile(out_apk, "w", compression=zipfile.ZIP_STORED):
                pass

        with zipfile.ZipFile(out_apk, "a", compression=zipfile.ZIP_STORED) as zout:
            for info, data in stored_infos:
                zi = zipfile.ZipInfo(info.filename, date_time=info.date_time)
                zi.compress_type = zipfile.ZIP_STORED
                zi.external_attr = info.external_attr
                zout.writestr(zi, data, compress_type=zipfile.ZIP_STORED)

        # Verify integrity and strict Android STORED invariants
        with zipfile.ZipFile(out_apk, "r") as zcheck:
            out_files = [i for i in zcheck.infolist() if not i.is_dir()]
            if len(out_files) != total_entries:
                raise RuntimeError(
                    f"Entry count mismatch after repack: expected {total_entries}, got {len(out_files)}"
                )
            for info in out_files:
                if info.filename.startswith("./") or "\\" in info.filename:
                    raise RuntimeError(f"Invalid APK zip path: {info.filename}")
                if info.filename == "resources.arsc" and info.compress_type != zipfile.ZIP_STORED:
                    raise RuntimeError("resources.arsc must remain ZIP_STORED")
                if info.filename.lower().endswith(FORCE_STORED_SUFFIXES) and info.compress_type != zipfile.ZIP_STORED:
                    raise RuntimeError(f"{info.filename} must remain ZIP_STORED")

        shutil.move(out_apk, apk_path)

    after_size = os.path.getsize(apk_path)
    saved_mb = (before_size - after_size) / 1048576.0
    print(
        f"[recompress-apk] {os.path.basename(apk_path)}: "
        f"{before_size / 1048576.0:.2f} MB -> {after_size / 1048576.0:.2f} MB "
        f"(saved {saved_mb:.2f} MB; {deflated_count} deflated via {'7z' if seven_zip else 'zlib-9'}, {len(stored_infos)} stored)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

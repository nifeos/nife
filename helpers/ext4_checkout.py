#!/usr/bin/env python3
"""Print the root of the `nifeos/ext4` checkout Cargo fetched for the pin.

The ext4 package and its oracle live in `nifeos/ext4`. Their manifests and scripts are in the
checkout Cargo places at the revision `xtask/Cargo.toml` pins, so CI and `script/ci-build` find
them through cargo metadata rather than a second path that can drift.

    python3 helpers/ext4_checkout.py

Name: provisional, minted 2026-12-18 (UTC) by lane/5019-ext4-move.
"""
import json
import os
import pathlib
import subprocess
import sys


def main():
    cargo = os.environ.get("CARGO", "cargo")
    done = subprocess.run(
        [cargo, "metadata", "--format-version", "1", "--locked", "--manifest-path", "Cargo.toml"],
        capture_output=True,
        text=True,
    )
    if done.returncode != 0:
        sys.exit(f"ext4_checkout: cargo metadata failed:\n{done.stderr}")
    packages = json.loads(done.stdout)["packages"]
    manifest = next(
        (package["manifest_path"] for package in packages if package["name"] == "ext4_server"),
        None,
    )
    if manifest is None:
        sys.exit("ext4_checkout: cargo metadata names no ext4_server package")
    root = pathlib.Path(manifest).parents[2]
    if not (root / "ext4-oracle" / "ext4_oracle" / "Cargo.toml").is_file():
        sys.exit(f"ext4_checkout: {root} holds no ext4 oracle")
    print(root)


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Judge an ext4 launch volume with Linux's tools: milestone 1131 (ext4 becomes the launch store,
and Linux reads the image).

Usage: launch_volume_check.py <image> <tree>
       launch_volume_check.py --make <ext4_oracle_format> <ext4_oracle_server_write> <work>

The first form judges a volume `cargo xtask base-image` wrote (`target/base-image-<arch>/launch.img`)
against the tree it staged beside it (`launch-tree`): `e2fsck -fn` must find the volume clean, and
the `debugfs` manifest (`debugfs_manifest.py`) must hold `activation/` with each staged file's
exact bytes under its own name, `lost+found`, and nothing else.

The second form makes a volume as base-image does, from the two binaries it runs: it stages a
generation and `current` in `<work>/launch-tree`, formats `<work>/launch.img` at 32 MiB, puts the
files on it through `ext4_server`'s file-service requests, and then judges it as the first form
does. The `ext4 read oracle` job runs it on each architecture, since base-image's own job boots one.

Each step that fails stops the run with what it printed. Needs e2fsprogs 1.47 or later.

Name: provisional, minted 2026-12-04 (UTC) by milestone/1131-ext4-becomes-the-launch-store. calef
names files.
"""
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DIRECTORY = 'activation'
# What base-image stages, as an example generation: the bytes do not matter to Linux, only that
# the volume returns them.
GENERATION = b'program-name\t1\tsha256:' + b'0' * 64 + b'\n'
CURRENT = b'1\n'


def fnv(data):
    h = 0xcbf29ce484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001b3) & 0xffffffffffffffff
    return h


def run(command, stdin=None):
    done = subprocess.run(command, input=stdin, capture_output=True)
    if done.returncode != 0:
        sys.exit(f'launch_volume_check.py: {" ".join(command)} exited {done.returncode}:\n'
                 f'{done.stdout.decode(errors="replace")}{done.stderr.decode(errors="replace")}')
    return done.stdout.decode()


def judge(image, tree):
    run(['e2fsck', '-fn', image])
    expected = {'/lost+found': ('Directory', '-'), f'/{DIRECTORY}': ('Directory', '-')}
    for name in sorted(os.listdir(tree)):
        with open(os.path.join(tree, name), 'rb') as f:
            data = f.read()
        expected[f'/{DIRECTORY}/{name}'] = ('RegularFile', f'{len(data)}:{fnv(data):016x}')
    found = {}
    for line in run([sys.executable, '-I', os.path.join(HERE, 'debugfs_manifest.py'),
                     image]).splitlines():
        fields = line.split('\t')
        found[fields[0]] = (fields[2], fields[12])
    if found != expected:
        sys.exit('launch_volume_check.py: debugfs reads another volume than was staged:\n'
                 f'  expected {sorted(expected.items())}\n  found    {sorted(found.items())}')
    return len(expected)


def make(format_binary, write_binary, work):
    tree, image = os.path.join(work, 'launch-tree'), os.path.join(work, 'launch.img')
    os.makedirs(tree, exist_ok=True)
    operations = f'mkdir /{DIRECTORY}\n'
    for name, data in (('1', GENERATION), ('current', CURRENT)):
        with open(os.path.join(tree, name), 'wb') as f:
            f.write(data)
        operations += f'put /{DIRECTORY}/{name} {os.path.join(tree, name)}\n'
    run([format_binary, image, '32'])
    run([write_binary, image, '512'], stdin=operations.encode())
    return image, tree


def main():
    if len(sys.argv) == 5 and sys.argv[1] == '--make':
        image, tree = make(*sys.argv[2:])
    elif len(sys.argv) == 3:
        image, tree = sys.argv[1:]
    else:
        sys.exit(__doc__)
    entries = judge(image, tree)
    print(f'launch_volume_check.py: {image}: e2fsck clean; debugfs reads the {entries} entries '
          'staged')


if __name__ == '__main__':
    main()

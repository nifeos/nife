#!/usr/bin/env python3
"""Judge an ext4 launch volume with Linux's tools: milestone 1131 (ext4 becomes the launch store,
and Linux reads the image).

Usage: launch_volume_check.py <image> <tree>
       launch_volume_check.py --make <ext4_from_tree> <work>

The first form judges the ext4 twin of the launch volume `cargo xtask base-image` wrote
(`target/base-image-<arch>/launch-ext4.img`) against the tree it staged beside it (`launch-tree`,
the volume's root): `e2fsck -fn` must find the volume clean, and the `debugfs` manifest
(`debugfs_manifest.py`) must hold each staged directory, each staged file's exact bytes and each
staged symbolic link's target under its own path, `lost+found`, and nothing else.

The second form makes a volume as base-image does, with the binary it runs: it stages
`activation/` with a generation, `current` and a symbolic link to `current` in
`<work>/launch-tree`, has `ext4_from_tree` write
`<work>/launch-ext4.img` at 32 MiB from it, and then judges it as the first form does. The `ext4
read oracle` job runs it on each architecture, since base-image's own job boots only one.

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
# A symbolic link the tree carries, since the boot disk's fixture holds one.
LINK = 'link-to-current'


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
    expected = {'/lost+found': ('Directory', '-')}
    for parent, directories, files in os.walk(tree):
        relative = os.path.relpath(parent, tree)
        at = '/' if relative == '.' else '/' + relative
        for name in directories + files:
            path = os.path.join(parent, name)
            if os.path.islink(path):
                expected[os.path.join(at, name)] = ('Symlink', os.fsencode(os.readlink(path)).hex())
        directories[:] = [d for d in directories if not os.path.islink(os.path.join(parent, d))]
        for name in directories:
            expected[os.path.join(at, name)] = ('Directory', '-')
        for name in files:
            if os.path.islink(os.path.join(parent, name)):
                continue
            with open(os.path.join(parent, name), 'rb') as f:
                data = f.read()
            expected[os.path.join(at, name)] = ('RegularFile', f'{len(data)}:{fnv(data):016x}')
    found = {}
    for line in run([sys.executable, '-I', os.path.join(HERE, 'debugfs_manifest.py'),
                     image]).splitlines():
        fields = line.split('\t')
        found[fields[0]] = (fields[2], fields[12])
    if found != expected:
        sys.exit('launch_volume_check.py: debugfs reads another volume than was staged:\n'
                 f'  expected {sorted(expected.items())}\n  found    {sorted(found.items())}')
    return len(expected)


def make(writer, work):
    tree, image = os.path.join(work, 'launch-tree'), os.path.join(work, 'launch-ext4.img')
    os.makedirs(os.path.join(tree, DIRECTORY), exist_ok=True)
    for name, data in (('1', GENERATION), ('current', CURRENT)):
        with open(os.path.join(tree, DIRECTORY, name), 'wb') as f:
            f.write(data)
    link = os.path.join(tree, DIRECTORY, LINK)
    if not os.path.islink(link):
        os.symlink('current', link)
    run([writer, image, '32', tree])
    return image, tree


def main():
    if len(sys.argv) == 4 and sys.argv[1] == '--make':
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

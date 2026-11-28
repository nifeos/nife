#!/usr/bin/env python3
"""Copy a borg repository that Linux made onto an ext4 volume through `ext4_server`, read it back
with Linux's tools, and hold it to `borg check`.

Usage: borg_round_trip.py <server-writer> <work-directory>

`<server-writer>` is the built `ext4_oracle_server_write` binary. In `<work-directory>` the script:

1. writes a source tree of its own (empty, small and multi-megabyte files, a deep directory and a
   wide one), makes a borg repository with `borg init --encryption none`, and takes two archives of
   the tree, changing it between them, so the repository holds several segments, an index and a
   hints file;
2. formats an empty image with `mkfs.ext4`, at 4 KiB blocks, and for each sector size in SECTORS
   copies the repository onto a fresh copy of it through the writer: `mkdir` for each directory and
   `put` for each file, every byte a `WRITE` request to the server;
3. judges the image with `e2fsck -fn`, which must find it clean, copies the repository back off it
   with `debugfs -R rdump`, and requires the copy to match the original byte for byte;
4. runs `borg check --verify-data` on the copy, then `borg extract` of the second archive, which
   must equal the source tree.

Each step that fails stops the run with what it printed. Needs borg 1.4 (BORG_VERSION is the one CI
pins and the script refuses any other), e2fsprogs 1.47 or later, and Linux.

See nifeos/record:design/roadmap/0190-ext4-read-write/write-oracle.md.

Name: provisional, minted 2026-11-28 (UTC) by lane/190-ext4-server-write-oracle. calef names files.
"""
import filecmp
import os
import shutil
import subprocess
import sys

BORG_VERSION = '1.4.4'
SECTORS = (4096, 512)
IMAGE_BYTES = 64 << 20
MASK = (1 << 64) - 1
ENVIRONMENT = dict(
    os.environ,
    BORG_UNKNOWN_UNENCRYPTED_REPO_ACCESS_IS_OK='yes',
    BORG_RELOCATED_REPO_ACCESS_IS_OK='yes',
    E2FSPROGS_FAKE_TIME='1600000000',
    E2FSCK_TIME='1600000000',
)


def stream(seed, length):
    """`write_compare.py`'s xorshift64 stream: bytes no compressor shrinks, the same every run."""
    state = ((seed * 0x9e3779b97f4a7c15) & MASK) | 1
    out = bytearray()
    while len(out) < length:
        state ^= (state << 13) & MASK
        state ^= state >> 7
        state ^= (state << 17) & MASK
        out += state.to_bytes(8, 'little')
    return bytes(out[:length])


def run(command, **kwargs):
    done = subprocess.run(command, capture_output=True, text=True, env=ENVIRONMENT, **kwargs)
    if done.returncode != 0:
        sys.exit(f'borg_round_trip.py: {" ".join(command)} exited {done.returncode}:\n'
                 f'{done.stdout}{done.stderr}')
    return done.stdout


def put(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'wb') as f:
        f.write(data)


def source_tree(root):
    put(os.path.join(root, 'empty'), b'')
    put(os.path.join(root, 'small.txt'), b'a borg repository on ext4\n')
    put(os.path.join(root, 'large.bin'), stream(1, 6 << 20))
    put(os.path.join(root, 'a/b/c/d/e/deep.bin'), stream(2, 70000))
    for i in range(200):
        put(os.path.join(root, f'wide/{i:03}'), stream(100 + i, i * 37))


def change_tree(root):
    put(os.path.join(root, 'small.txt'), b'changed between the archives\n')
    os.unlink(os.path.join(root, 'wide/007'))
    put(os.path.join(root, 'second.bin'), stream(3, 1 << 20))


def operations(repository):
    """The writer's operations that build `repository` under /repository on an empty volume."""
    out = ['mkdir /repository']
    for directory, subdirectories, files in os.walk(repository):
        subdirectories.sort()
        below = os.path.relpath(directory, repository)
        at = '/repository' if below == '.' else '/repository/' + below
        out += [f'mkdir {at}/{name}' for name in subdirectories]
        out += [f'put {at}/{name} {os.path.join(directory, name)}' for name in sorted(files)]
    return out


def main():
    if len(sys.argv) != 3:
        sys.exit('usage: borg_round_trip.py <server-writer> <work-directory>')
    writer, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    version = run(['borg', '--version']).split()[-1]
    if version != BORG_VERSION:
        sys.exit(f'borg_round_trip.py: borg {version}; this oracle pins {BORG_VERSION}')
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    ENVIRONMENT['BORG_BASE_DIR'] = os.path.join(work, 'borg-home')
    source, repository = os.path.join(work, 'source'), os.path.join(work, 'repository')
    source_tree(source)
    run(['borg', 'init', '--encryption', 'none', repository])
    run(['borg', 'create', f'{repository}::first', '.'], cwd=source)
    change_tree(source)
    run(['borg', 'create', f'{repository}::second', '.'], cwd=source)
    empty = os.path.join(work, 'empty.img')
    with open(empty, 'wb') as f:
        f.truncate(IMAGE_BYTES)
    run(['mkfs.ext4', '-q', '-F', '-b', '4096', '-E', 'root_owner=0:0', empty])
    script = '\n'.join(operations(repository)) + '\n'
    for sector in SECTORS:
        image = os.path.join(work, f'repository.{sector}.img')
        shutil.copyfile(empty, image)
        done = subprocess.run([writer, image, str(sector)], input=script, capture_output=True,
                              text=True)
        if done.returncode != 0:
            sys.exit(f'borg_round_trip.py: the writer exited {done.returncode} at {sector}:\n'
                     f'{done.stdout}{done.stderr}')
        run(['e2fsck', '-fn', image])
        back = os.path.join(work, f'back.{sector}')
        os.makedirs(back)
        run(['debugfs', '-R', f'rdump /repository {back}', image])
        copy = os.path.join(back, 'repository')
        differ = compare(repository, copy)
        if differ:
            sys.exit(f'borg_round_trip.py: the copy read back at {sector} differs: {differ}')
        run(['borg', 'check', '--verify-data', copy])
        extracted = os.path.join(work, f'extracted.{sector}')
        os.makedirs(extracted)
        run(['borg', 'extract', f'{copy}::second'], cwd=extracted)
        differ = compare(source, extracted)
        if differ:
            sys.exit(f'borg_round_trip.py: the archive extracted at {sector} differs: {differ}')
        os.unlink(image)
        print(f'borg_round_trip.py: sector {sector}: e2fsck clean, the repository reads back '
              f'byte for byte, borg check passes, the archive extracts equal')


def compare(left, right):
    """The relative paths whose presence or bytes differ between two trees, as one string."""
    found = []

    def walk(comparison, below):
        found.extend(os.path.join(below, n) for n in comparison.left_only + comparison.right_only)
        _, mismatch, errors = filecmp.cmpfiles(comparison.left, comparison.right,
                                               comparison.common_files, shallow=False)
        found.extend(os.path.join(below, n) for n in mismatch + errors)
        for name, sub in comparison.subdirs.items():
            walk(sub, os.path.join(below, name))

    walk(filecmp.dircmp(left, right), '')
    return ', '.join(sorted(found))


if __name__ == '__main__':
    main()

#!/usr/bin/env python3
"""Have `ext4_server` write a drive Linux formatted, under QEMU, and judge the drive with Linux's
tools afterwards: milestone 190 (ext4, read and write), its QEMU leg.

Usage: qemu_round_trip.py <architecture> <work-directory>

`<architecture>` is aarch64, riscv64 or x86_64. In `<work-directory>` the script:

1. makes a borg repository of two archives, as borg_round_trip.py does, and a staging tree that
   holds it under `linux/`, a stream file Linux wrote, and `workload`, the script the guest runs
   (fixtures/src/fs_test_client/ext4_workload.rs has its words);
2. formats a 64 MiB image with `mkfs.ext4 -d` from that tree, at 4 KiB blocks;
3. boots the system tests on that architecture, filtered to `ext4_server_tests`, with the image as
   the sixth block device (`NIFE_EXT4_DISK`) and the test-only server program packed
   (`NIFE_EXT4_SERVER_REQUIRED`). The guest reads the files Linux wrote, copies the repository
   into `copy/` through the server, writes new files, renames, removes, sets an extended attribute
   and syncs, and the server unmounts the volume before the run ends;
4. judges the image: `e2fsck -fn` must find it clean; `debugfs` must show each change and nothing
   else (the renamed file at its new name only, the removed file and directory gone, the written
   bytes and the attribute's value as the guest wrote them); the copied repository read back with
   `debugfs -R rdump` must match the original byte for byte; `borg check --verify-data` must pass
   on it, and `borg extract` of its second archive must equal the source tree;
5. judges the ext4 filesystem `ext4_formatter` made in the blank disk's data partition
   (`target/nifefs-blank.img`): `e2fsck -fn` on a copy of the partition must find it clean, and
   `debugfs` must read back the file the formatter wrote.

Each step that fails stops the run with what it printed. Needs borg 1.4 (borg_round_trip.py pins
the version), e2fsprogs 1.47 or later, Linux, and what `script/test` needs.

Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu. calef names files.
"""
import os
import shutil
import subprocess
import sys

# Run as `python3 -I`, which leaves the script's own directory off the path: put it back, for the
# one sibling this imports.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import borg_round_trip as borg  # noqa: E402

ARCHITECTURES = ('aarch64', 'riscv64', 'x86_64')
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BLANK = os.path.join(ROOT, 'target', 'nifefs-blank.img')
# The data partition's place on the blank disk, in 512-byte sectors, and the file the formatter
# writes into it: `moho_abi::blank_disk` (DATA, MADE_NAME, MADE_BODY).
DATA_FIRST_SECTOR, DATA_LAST_SECTOR = 30720, 129_023
MADE_NAME = 'made-on-target'
MADE_BODY = b'CRK57: this filesystem was created on the target\n'

# What the guest writes, as (path, length, seed) of borg_round_trip.py's stream.
LINUX_STREAM = ('linux/stream.bin', 200_000, 5)
WRITTEN = ('new/written.bin', 300_000, 7)
SMALL = ('new/small', 10, 8)
RENAMED_FROM, RENAMED_TO = 'scratch/before', 'scratch/after'
RENAMED = (RENAMED_FROM, 5000, 9)
REMOVED = ('scratch/removed', 4096, 10)
REMOVED_DIRECTORY = 'scratch/gone'
ATTRIBUTE = ('user.ext4_leg', 32, 11)


def workload(repository):
    """The guest's script: one operation a line, every path relative to the volume's root."""
    lines = [f'check {LINUX_STREAM[0]} {LINUX_STREAM[1]} {LINUX_STREAM[2]}', 'mkdir copy',
             'mkdir copy/repository']
    for directory, subdirectories, files in os.walk(repository):
        subdirectories.sort()
        below = os.path.relpath(directory, repository)
        at = 'repository' if below == '.' else f'repository/{below}'
        lines += [f'mkdir copy/{at}/{name}' for name in subdirectories]
        lines += [f'copy linux/{at}/{name} copy/{at}/{name}' for name in sorted(files)]
    lines += ['mkdir new', 'mkdir scratch']
    lines += [f'put {p} {n} {s}' for p, n, s in (WRITTEN, SMALL, RENAMED, REMOVED)]
    lines += [f'rename {RENAMED_FROM} {RENAMED_TO}', f'unlink {REMOVED[0]}',
              f'mkdir {REMOVED_DIRECTORY}', f'rmdir {REMOVED_DIRECTORY}',
              f'setxattr {WRITTEN[0]} {ATTRIBUTE[0]} {ATTRIBUTE[1]} {ATTRIBUTE[2]}',
              f'check {WRITTEN[0]} {WRITTEN[1]} {WRITTEN[2]}', 'sync']
    return '\n'.join(lines) + '\n'


def prepare(work):
    """Steps 1 and 2: the source tree, the repository, and the image Linux formats."""
    source, repository = os.path.join(work, 'source'), os.path.join(work, 'repository')
    borg.source_tree(source)
    borg.run(['borg', 'init', '--encryption', 'none', repository])
    borg.run(['borg', 'create', f'{repository}::first', '.'], cwd=source)
    borg.change_tree(source)
    borg.run(['borg', 'create', f'{repository}::second', '.'], cwd=source)
    staging = os.path.join(work, 'staging')
    shutil.copytree(repository, os.path.join(staging, 'linux', 'repository'))
    borg.put(os.path.join(staging, LINUX_STREAM[0]), borg.stream(LINUX_STREAM[2], LINUX_STREAM[1]))
    script = workload(repository)
    borg.put(os.path.join(staging, 'workload'), script.encode())
    image = os.path.join(work, 'ext4.img')
    with open(image, 'wb') as f:
        f.truncate(borg.IMAGE_BYTES)
    borg.run(['mkfs.ext4', '-q', '-F', '-b', '4096', '-E', 'root_owner=0:0', '-d', staging, image])
    borg.run(['e2fsck', '-fn', image])
    return source, repository, image, script.count('\n')


def boot(architecture, image):
    """Step 3: the system tests on `architecture`, filtered to this leg's test."""
    environment = dict(os.environ, NIFE_EXT4_DISK=image, NIFE_EXT4_SERVER_REQUIRED='1')
    done = subprocess.run([os.path.join(ROOT, 'script', 'test'), '--arch', architecture, '--test',
                           'ext4_server_'], cwd=ROOT, env=environment)
    if done.returncode != 0:
        sys.exit(f'qemu_round_trip.py: the {architecture} boot exited {done.returncode}')


def debugfs(image, request):
    return borg.run(['debugfs', '-R', request, image])


def present(image, path):
    """Does `path` name an inode on the volume? `debugfs stat` says so when it does not."""
    done = subprocess.run(['debugfs', '-R', f'stat /{path}', image], capture_output=True,
                          text=True, env=borg.ENVIRONMENT)
    return 'File not found' not in done.stderr and done.returncode == 0


def judge(work, source, repository, image):
    """Step 4."""
    borg.run(['e2fsck', '-fn', image])
    back = os.path.join(work, 'back')
    os.makedirs(back)
    for directory in ('copy', 'new', 'scratch', 'linux'):
        debugfs(image, f'rdump /{directory} {back}')
    for path, length, seed in (LINUX_STREAM, WRITTEN, SMALL, (RENAMED_TO, *RENAMED[1:])):
        with open(os.path.join(back, path), 'rb') as f:
            if f.read() != borg.stream(seed, length):
                sys.exit(f'qemu_round_trip.py: /{path} does not hold what the guest wrote')
    scratch = sorted(os.listdir(os.path.join(back, 'scratch')))
    if scratch != [os.path.basename(RENAMED_TO)]:
        sys.exit(f'qemu_round_trip.py: scratch/ holds {scratch}, not the renamed file alone')
    for gone in (RENAMED_FROM, REMOVED[0], REMOVED_DIRECTORY):
        if present(image, gone):
            sys.exit(f'qemu_round_trip.py: /{gone} is still on the volume')
    value = os.path.join(work, 'attribute')
    debugfs(image, f'ea_get -f {value} /{WRITTEN[0]} {ATTRIBUTE[0]}')
    with open(value, 'rb') as f:
        if f.read() != borg.stream(ATTRIBUTE[2], ATTRIBUTE[1]):
            sys.exit(f'qemu_round_trip.py: {ATTRIBUTE[0]} of /{WRITTEN[0]} is not what was set')
    copy = os.path.join(back, 'copy', 'repository')
    differ = borg.compare(repository, copy)
    if differ:
        sys.exit(f'qemu_round_trip.py: the repository copied in the guest differs: {differ}')
    borg.run(['borg', 'check', '--verify-data', copy])
    extracted = os.path.join(work, 'extracted')
    os.makedirs(extracted)
    borg.run(['borg', 'extract', f'{copy}::second'], cwd=extracted)
    differ = borg.compare(source, extracted)
    if differ:
        sys.exit(f'qemu_round_trip.py: the archive extracted from the copy differs: {differ}')


def judge_formatted(work):
    """Step 5: the partition `ext4_formatter` made, copied out of the blank disk."""
    partition = os.path.join(work, 'formatted.img')
    with open(BLANK, 'rb') as disk, open(partition, 'wb') as out:
        disk.seek(DATA_FIRST_SECTOR * 512)
        out.write(disk.read((DATA_LAST_SECTOR + 1 - DATA_FIRST_SECTOR) * 512))
    borg.run(['e2fsck', '-fn', partition])
    body = subprocess.run(['debugfs', '-R', f'cat /{MADE_NAME}', partition], capture_output=True,
                          env=borg.ENVIRONMENT, check=True).stdout
    if body != MADE_BODY:
        sys.exit(f'qemu_round_trip.py: /{MADE_NAME} in the formatted partition holds {body!r}')


def main():
    if len(sys.argv) != 3 or sys.argv[1] not in ARCHITECTURES:
        sys.exit(f'usage: qemu_round_trip.py <{"|".join(ARCHITECTURES)}> <work-directory>')
    architecture, work = sys.argv[1], os.path.abspath(sys.argv[2])
    version = borg.run(['borg', '--version']).split()[-1]
    if version != borg.BORG_VERSION:
        sys.exit(f'qemu_round_trip.py: borg {version}; this oracle pins {borg.BORG_VERSION}')
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    borg.ENVIRONMENT['BORG_BASE_DIR'] = os.path.join(work, 'borg-home')
    source, repository, image, lines = prepare(work)
    boot(architecture, image)
    judge(work, source, repository, image)
    judge_formatted(work)
    print(f'qemu_round_trip.py: {architecture}: {lines} script lines through ext4_server; e2fsck '
          f'clean, every change on the volume and no other, the copied repository reads back byte '
          f'for byte, borg check passes, the archive extracts equal; the filesystem ext4_formatter '
          f'made is clean and holds its file')


if __name__ == '__main__':
    main()

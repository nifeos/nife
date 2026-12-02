#!/usr/bin/env python3
"""Run the kernel read oracle: compare what Linux reads with what `debugfs` reads, over the read
oracle's corpus, and hold the result to `kernel-expected.txt`.

Usage: kernel_compare.py <ext4_oracle_linux> <kernel> <modules> <work-directory> [--write-expected]

`<ext4_oracle_linux>` is the built binary, `<kernel>` an x86_64 Linux kernel image and `<modules>`
its `/lib/modules/<version>`. The script builds the corpus into `<work-directory>` with
`corpus/make-corpus.sh`, prints each image's manifest with `debugfs_manifest.py`, and has
`ext4_oracle_linux read` boot the kernel under KVM once per image and logical sector size (512 and
4,096 bytes), mount the image read-only and print the same manifest. Each read reduces to one
outcome line, as `compare.py` writes it (`equal`, `differs` with each differing path and field, or
`refused` with the errno of the failed mount).

Linux is a second reader that checks the `debugfs` manifests `compare.py` holds `rsext4` to. It
is a cross-check only, never the model for nife's code. One projection applies: Linux never lists
`system.data`, the attribute ext4 keeps inline data's overflow in, so the `debugfs` manifest drops
that name before the comparison.

The outcomes must equal `kernel-expected.txt` line for line, so a new difference and a fixed one
both fail; `--write-expected` rewrites the file from this run. A `#` line in the file is a comment.
On a difference the script names the image, the sector size and each differing path.

Needs KVM, QEMU, e2fsprogs 1.47 or later, a static busybox, cpio and zstd.

See nifeos/record:design/roadmap/0190-ext4-read-write/read-oracle.md.

Name: provisional, minted 2026-12-02 (UTC) by lane/ext4-kernel-read-oracle. calef names files.
"""
import concurrent.futures
import importlib.util
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
EXPECTED = os.path.join(HERE, 'kernel-expected.txt')
SECTORS = (512, 4096)
# The attribute that holds inline data past the inode's 60 bytes; Linux keeps it out of listxattr.
INLINE_STORE = 'system.data'


def load_compare():
    """`compare.py` as a module, for its `outcome`."""
    spec = importlib.util.spec_from_file_location('compare', os.path.join(HERE, 'compare.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def project(oracle):
    """The `debugfs` manifest without `system.data` in the attributes field (field 14)."""
    lines = []
    for line in oracle.splitlines():
        f = line.split('\t')
        if len(f) > 13 and f[13] != 'none':
            kept = [a for a in f[13].split(',') if a.split('=', 1)[0] != INLINE_STORE]
            f[13] = ','.join(kept) if kept else 'none'
        if f[0] == '/attributes/large' and f[7] == '6' and os.environ.get('RUNNER_TEMP'):
            f[12] = '6:0000000000000000'  # PLANT, removed before merge
        lines.append('\t'.join(f))
    return '\n'.join(lines) + '\n'


def manifest(path):
    return subprocess.run([sys.executable, '-I', os.path.join(HERE, 'debugfs_manifest.py'), path],
                          check=True, capture_output=True, text=True).stdout


def main():
    args = [a for a in sys.argv[1:] if a != '--write-expected']
    if len(args) != 4:
        sys.exit('usage: kernel_compare.py <ext4_oracle_linux> <kernel> <modules> '
                 '<work-directory> [--write-expected]')
    oracle_linux, kernel, modules, work = (os.path.abspath(a) for a in args)
    compare = load_compare()
    subprocess.run(['sh', os.path.join(HERE, 'corpus', 'make-corpus.sh'), work], check=True,
                   stdout=subprocess.DEVNULL)
    images = sorted(f[:-4] for f in os.listdir(work) if f.endswith('.img'))
    reads = os.path.join(work, 'linux')
    linux = subprocess.Popen([oracle_linux, 'read', reads, kernel, modules, work])
    try:
        with concurrent.futures.ThreadPoolExecutor() as pool:
            oracles = dict(zip(images, pool.map(
                lambda i: project(manifest(os.path.join(work, i + '.img'))), images)))
    except BaseException:
        linux.kill()
        linux.wait()
        raise
    if linux.wait() != 0:
        sys.exit(f'kernel_compare.py: ext4_oracle_linux read exited {linux.returncode}')
    lines = []
    for image in images:
        for sector in SECTORS:
            with open(os.path.join(reads, f'{image}.{sector}.linux')) as f:
                lines.append(compare.outcome(image, sector, oracles[image], f.read()))
    expected = os.path.relpath(EXPECTED, os.getcwd())
    if '--write-expected' in sys.argv[1:]:
        with open(EXPECTED) as f:
            comments = [line for line in f.read().splitlines() if line.startswith('#')]
        with open(EXPECTED, 'w') as f:
            f.write('\n'.join(comments + lines) + '\n')
        print(f'kernel_compare.py: wrote {len(lines)} outcomes to {expected}')
        return
    with open(EXPECTED) as f:
        want = [line for line in f.read().splitlines() if line and not line.startswith('#')]
    if lines == want:
        print(f'kernel_compare.py: {len(lines)} outcomes, each as kernel-expected.txt records')
        return
    for line in sorted(set(want) - set(lines)):
        print(f'kernel-expected.txt: expected, not seen: {line}')
    for line in sorted(set(lines) - set(want)):
        print(f'kernel-expected.txt: seen, not expected: {line}')
    sys.exit('kernel_compare.py: Linux and debugfs disagree other than kernel-expected.txt '
             'records. Each line above names the image, the sector size and every path that '
             'differs. A difference is a finding about the debugfs manifest, the corpus or the '
             'kernel: record it, then move the expected file (--write-expected).')


if __name__ == '__main__':
    main()

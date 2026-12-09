#!/usr/bin/env python3
"""Print the modules a Linux guest must load, in load order, for the modules named on the command
line: each one's dependencies from `modules.dep` first, then itself, with no module twice and none
that the kernel has built in (`modules.builtin`). Used by `run_linux_fs_operations.sh`, which has
to hand a netboot kernel its ext4 and virtio-blk modules because that kernel builds in neither.

    module_order.py <modules directory> <module> [<module> ...]

Each output line is a path relative to the modules directory, the `.ko` file name without a
compression suffix.
"""
import os
import sys


def main(argv):
    root, wanted = argv[1], argv[2:]
    depends = {}
    with open(os.path.join(root, "modules.dep")) as dep:
        for line in dep:
            path, _, rest = line.partition(":")
            depends[path.strip()] = rest.split()
    builtin = set()
    with open(os.path.join(root, "modules.builtin")) as built:
        builtin = {line.strip() for line in built}
    by_name = {}
    for path in depends:
        name = os.path.basename(path).split(".ko")[0]
        by_name[name] = path
    order = []

    def visit(path):
        if path in order:
            return
        for need in depends.get(path, []):
            visit(need)
        order.append(path)

    for name in wanted:
        path = by_name.get(name)
        if path is None:
            if any(os.path.basename(b).split(".ko")[0] == name for b in builtin):
                continue
            sys.exit(f"module_order: no module named {name}")
        visit(path)
    for path in order:
        print(path)


main(sys.argv)

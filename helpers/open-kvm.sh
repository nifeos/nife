#!/bin/sh
# Make /dev/kvm usable by the runner user, and say what it is.
#
#     helpers/open-kvm.sh
#
# On a hosted runner the device is root's, and GitHub's documented recipe hands it to every user.
# A device that is already writable ends the step at once, since a host with no /etc/udev/rules.d
# would fail the recipe on `sudo tee`. Every job that wants KVM runs this one script, so no workflow
# holds a copy of the recipe. KVM_DEVICE names another device path for helpers/open-kvm-selftest.sh.
#
# Name: provisional, minted by lane/owned-runner-flip-safe.

set -eu

device=${KVM_DEVICE:-/dev/kvm}

if [ -w "$device" ]; then
    ls -l "$device"
    exit 0
fi

echo 'KERNEL=="kvm", GROUP="kvm", MODE="0666", OPTIONS+="static_node=kvm"' | sudo tee /etc/udev/rules.d/99-kvm4all.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --name-match=kvm
ls -l "$device"

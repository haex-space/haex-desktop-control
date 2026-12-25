#!/usr/bin/env bash
# A machine with Windows 11, to try input on a desktop that may break. It shares nothing with the host and has no way out.
#
# vm/windows/machine.sh DIRECTORY            starts it
# vm/windows/machine.sh DIRECTORY install    makes it first, which takes about ten minutes and needs nobody
#
# DIRECTORY holds everything of the machine, up to 60 GB. Before the installation, put into it:
#   windows.iso   the evaluation of Windows 11 Enterprise, from https://www.microsoft.com/evalcenter
#   openssh.msi   the 64 bit package from https://github.com/PowerShell/Win32-OpenSSH/releases
#   key.pub       a public ssh key
#
# Its screen is at 127.0.0.1:5927 for a VNC program, without a password, and its user is "tester" with the password "tester":
# whoever uses this computer can get in, so nothing private belongs into the machine. C:\ready.txt says that it is set up. Then:
#
# cargo build --release --example device_check   on a Windows, or for the target x86_64-pc-windows-gnu
# scp -P 22127 device_check.exe tester@127.0.0.1:C:/
# ssh -p 22127 tester@127.0.0.1
# schtasks /create /tn check /sc once /st 00:00 /it /tr "cmd /k C:\device_check.exe --stress-in-a-virtual-machine"
# schtasks /run /tn check
#
# The way through schtasks is needed because ssh has no desktop: started there, the check finds no screen.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if ! { command -v qemu-system-x86_64 && command -v xorriso; } >/dev/null; then
    [ -z "${MACHINE_IN_NIX:-}" ] || { echo "qemu or xorriso is missing" >&2; exit 1; }
    export MACHINE_IN_NIX=1
    exec nix shell --inputs-from "$here/../.." nixpkgs#qemu_kvm nixpkgs#xorriso --command bash "${BASH_SOURCE[0]}" "$@"
fi
firmware=$(nix build --no-link --print-out-paths --inputs-from "$here/../.." nixpkgs#OVMF.fd)/FV
cd "$1"

more=()
if [ "${2:-}" = install ]; then
    [ ! -e disk.qcow2 ] || { echo "there is a machine in $1 already" >&2; exit 1; }
    rm -rf setup && mkdir setup
    cp "$here/autounattend.xml" "$here/setup.cmd" openssh.msi key.pub setup/
    xorriso -as mkisofs -quiet -J -r -V SETUP -o setup.iso setup
    install -m 644 "$firmware/OVMF_VARS.fd" vars.fd
    qemu-img create -q -f qcow2 disk.qcow2 60G
    more=(
        -drive file=windows.iso,media=cdrom,readonly=on,if=none,id=windows -device ide-cd,drive=windows,bus=ahci.1,bootindex=2
        -drive file=setup.iso,media=cdrom,readonly=on,if=none,id=setup -device ide-cd,drive=setup,bus=ahci.2
    )
    # The image starts only if a key is pressed.
    more+=(-monitor stdio)
    exec < <(for _ in $(seq 25); do sleep 1; echo sendkey ret; done)
fi

# The firmware knows Secure Boot and hangs without smm and the secure property.
qemu-system-x86_64 -name windows-check -machine q35,smm=on -enable-kvm -smp 6 -m 8G \
    -cpu host,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time \
    -global driver=cfi.pflash01,property=secure,value=on -global ICH9-LPC.disable_s3=1 \
    -drive "if=pflash,format=raw,readonly=on,file=$firmware/OVMF_CODE.fd" -drive if=pflash,format=raw,file=vars.fd \
    -device ahci,id=ahci -drive file=disk.qcow2,if=none,id=disk,discard=unmap -device ide-hd,drive=disk,bus=ahci.0,bootindex=1 \
    "${more[@]}" \
    -netdev user,id=net,restrict=on,hostfwd=tcp:127.0.0.1:22127-:22 -device e1000e,netdev=net \
    -device qemu-xhci -device usb-tablet -device usb-kbd -vga std -rtc base=localtime \
    -vnc 127.0.0.1:27 -qmp unix:qmp.sock,server=on,wait=off -display none

# A machine with GNOME, to try input on a desktop that may break. It shares nothing with the host and has no way out.
#
# nix build --impure --file vm/gnome.nix --argstr check <device_check> --argstr key <public ssh key>
#
# result/bin/run-nixos-vm starts it. Its screen is at 127.0.0.1:5927 for a VNC program, without a password: whoever uses
# this computer can get in, so nothing private belongs into the machine. Once the desktop is there:
#
# ssh -p 22127 tester@127.0.0.1
# systemd-run --user --pty --setenv=LD_LIBRARY_PATH="$LD_LIBRARY_PATH" device_check --stress-in-a-virtual-machine
#
# The desktop then asks for the access. In the VNC program, switch on "Allow Remote Interaction" and share the screen. The
# question may be behind the window of the check: Alt and Tab bring it to the front.
{ check, key }:
let
  nixpkgs = (builtins.getFlake (toString ../.)).inputs.nixpkgs;
  machine = nixpkgs.lib.nixosSystem {
    system = "x86_64-linux";
    modules = [
      "${nixpkgs}/nixos/modules/virtualisation/qemu-vm.nix"
      (
        { lib, pkgs, ... }:
        {
          services.displayManager.gdm.enable = true;
          services.displayManager.autoLogin = {
            enable = true;
            user = "tester";
          };
          services.desktopManager.gnome.enable = true;
          services.gnome.gnome-initial-setup.enable = false;
          environment.gnome.excludePackages = [ pkgs.gnome-tour ];
          users.users.tester = {
            isNormalUser = true;
            uid = 1000;
            openssh.authorizedKeys.keys = [ key ];
          };
          users.users.root.openssh.authorizedKeys.keys = [ key ];
          services.openssh.enable = true;
          environment.systemPackages = [
            pkgs.python3Minimal
            (pkgs.runCommand "device-check" { } ''
              install -D ${
                builtins.path {
                  path = check;
                  name = "device_check";
                }
              } $out/bin/device_check
            '')
          ];
          # What the check was linked with, and what its window loads when it starts.
          environment.sessionVariables.LD_LIBRARY_PATH = lib.makeLibraryPath [
            pkgs.libxkbcommon
            pkgs.pipewire
            pkgs.stdenv.cc.cc.lib
            pkgs.wayland
          ];
          system.stateVersion = "26.11";

          virtualisation = {
            memorySize = 6144;
            cores = 4;
            diskSize = 4096;
            graphics = true;
            useNixStoreImage = true;
            writableStore = false;
            sharedDirectories = lib.mkForce { };
            restrictNetwork = true;
            forwardPorts = [
              {
                from = "host";
                host.address = "127.0.0.1";
                host.port = 22127;
                guest.port = 22;
              }
            ];
            qemu.options = [
              "-vnc 127.0.0.1:27"
              "-device usb-ehci"
              "-qmp unix:qmp.sock,server=on,wait=off"
            ];
          };
        }
      )
    ];
  };
in
machine.config.system.build.vm

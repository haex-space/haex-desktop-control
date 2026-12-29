# The system libraries this library builds and runs against; `flake.nix` reads this list.
pkgs:
pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
  # The window of the device check loads these when it starts.
  pkgs.libxkbcommon
  pkgs.wayland
  # The `pipewire` crate generates its bindings with clang.
  pkgs.pipewire
  pkgs.pkg-config
  pkgs.rustPlatform.bindgenHook
]

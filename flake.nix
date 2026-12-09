{
  description = "Development shell for yaki (焼き)";

  inputs = {
    nixpkgs.url = "nixpkgs";
    devshell.url = "github:numtide/devshell";
    devshell.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs =
    { nixpkgs, devshell, ... }:
    {
      devShells = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ devshell.overlays.default ];
          };
        in
        {
          default = pkgs.devshell.mkShell {
            name = "yaki";
            env = [
              {
                name = "PKG_CONFIG_PATH";
                value = pkgs.lib.makeSearchPathOutput "dev" "lib/pkgconfig" (
                  pkgs.lib.closePropagation [ pkgs.gtk4 ]
                );
              }
            ];
            packages = with pkgs; [
              cargo
              clippy
              dbus
              rustc
              rustfmt
              rust-analyzer
              stdenv.cc
              pkg-config
              gtk4.dev
            ];
          };
        }
      );
    };
}

{
  description = "Laqtah — local-first game clipper";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
    in {
      packages = nixpkgs.lib.genAttrs systems (system: {
        default = nixpkgs.legacyPackages.${system}.callPackage ./packaging/nix/package.nix { };
      });

      formatter = nixpkgs.lib.genAttrs systems (system:
        nixpkgs.legacyPackages.${system}.nixfmt-rfc-style);
    };
}

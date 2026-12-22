{
  description = "Declarative MacBook Touch Bar customizer for Linux powered by Pleamar";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "pleamar-dfr";
          version = "0.1.0";
          src = ./.;

          cargoLock = {
            lockFile = ./Cargo.lock;
            allowBuiltinFetchGit = true;
          };

          nativeBuildInputs = with pkgs; [
            pkg-config
            gcc
          ];

          buildInputs = with pkgs; [
            fontconfig
            wayland
            vulkan-loader
          ];

          cargoBuildFlags = [ "--bin" "pleamar-dfrd" "--bin" "pleamar-dfr" ];

          postInstall = ''
            install -Dm644 systemd/99-pleamar-dfr.rules $out/lib/udev/rules.d/99-pleamar-dfr.rules
            install -Dm644 systemd/pleamar-dfrd.service $out/lib/systemd/system/pleamar-dfrd.service
            install -Dm644 systemd/pleamar-dfr.service $out/lib/systemd/user/pleamar-dfr.service
            install -Dm644 themes/default/touchbar.plm $out/share/pleamar-dfr/themes/default/touchbar.plm
            install -Dm644 themes/default/touchbar.luau $out/share/pleamar-dfr/themes/default/touchbar.luau
            install -Dm644 skill/SKILL.md $out/share/pleamar-dfr/skill/SKILL.md
          '';

          meta = with pkgs.lib; {
            description = "Declarative MacBook Touch Bar customizer for Linux powered by Pleamar";
            homepage = "https://github.com/12ohit/pleamar-dfr";
            license = licenses.gpl3Plus;
            platforms = systems;
          };
        };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            pkg-config
            gcc
          ];
          buildInputs = with pkgs; [
            fontconfig
            wayland
            vulkan-loader
          ];
        };
      });
    };
}

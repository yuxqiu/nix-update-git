{
  description = "Update git references in Nix flake files and Nix expressions";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      cargoToml = fromTOML (builtins.readFile ./Cargo.toml);
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
      pkgsFor = system: import nixpkgs { inherit system; };
      # The programs nix-update-git runs: git, and git-lfs for `fetchLFS`,
      # which nixpkgs' fetchgit also fetches with, and GNU tar and gzip, which
      # its prefetch-npm-deps packs npm git dependencies with.
      runtimeDepsFor = pkgs: [
        pkgs.git
        pkgs.git-lfs
        pkgs.gnutar
        pkgs.gzip
      ];

      # nix-update-git built from `pkgs`, so its dependencies come from that
      # package set: this flake's own for `packages`, the user's for the
      # overlay and the Home Manager module, so their overlays and pinned
      # packages reach it.
      nixUpdateGitFor =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = cargoToml.package.name;
          version = cargoToml.package.version;
          src = pkgs.lib.cleanSource self;
          cargoLock.lockFile = ./Cargo.lock;

          NIX_UPDATE_GIT_HASH = self.shortRev or "unknown";

          nativeBuildInputs = with pkgs; [
            makeWrapper
            installShellFiles
            git
          ];

          # The tests run the programs the tool runs.
          nativeCheckInputs = runtimeDepsFor pkgs;

          postInstall = ''
            wrapProgram $out/bin/nix-update-git \
              --prefix PATH : ${pkgs.lib.makeBinPath (runtimeDepsFor pkgs)}
          ''
          + pkgs.lib.optionalString (pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform) ''
            installShellCompletion --cmd nix-update-git \
              --bash <($out/bin/nix-update-git completions bash) \
              --zsh <($out/bin/nix-update-git completions zsh) \
              --fish <($out/bin/nix-update-git completions fish)
          '';

          meta = with pkgs.lib; {
            description = "Update git references in Nix flake files and Nix expressions";
            homepage = "https://github.com/yuxqiu/nix-update-git";
            license = licenses.mit;
            mainProgram = "nix-update-git";
          };
        };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          nix-update-git = nixUpdateGitFor pkgs;
          default = self.packages.${system}.nix-update-git;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
        in
        {
          default = pkgs.mkShell {
            packages =
              with pkgs;
              [
                rustc
                cargo
                clippy
                rustfmt
                rust-analyzer
                cargo-watch
              ]
              ++ runtimeDepsFor pkgs;
          };
        }
      );

      overlays.default = final: _prev: { nix-update-git = nixUpdateGitFor final; };

      homeManagerModules.default = import ./nix/hm-module.nix nixUpdateGitFor;
    };
}

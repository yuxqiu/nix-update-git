# Home Manager module: installs nix-update-git, built from the configuration's
# `pkgs` so its overlays and pinned packages reach nix-update-git's
# dependencies.
nixUpdateGitFor:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.nix-update-git;
in
{
  options.programs.nix-update-git = {
    enable = lib.mkEnableOption "nix-update-git, which updates git references in Nix files";

    package = lib.mkOption {
      type = lib.types.package;
      default = nixUpdateGitFor pkgs;
      defaultText = lib.literalMD "nix-update-git built from this configuration's `pkgs`";
      description = "The nix-update-git package.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];
  };
}

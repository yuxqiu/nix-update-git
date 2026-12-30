# A GitHub release tarball URL at the src of mkDerivation moves the
# derivation's version with it and fills the empty hash. The recording
# fixes the tags and hashes, so the snapshot stays deterministic offline.
{
  src = stdenv.mkDerivation rec {
    version = "3.4";
    src = fetchTarball {
      url = "https://github.com/tmux/tmux/releases/download/3.4/tmux-3.4.tar.gz";
      hash = "";
    };
  };
}

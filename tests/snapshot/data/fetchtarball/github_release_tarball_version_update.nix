# redact: new
# GitHub release tarball URL with version tag, not pinned.
# The tag (3.4) moves to the newest matching release tag in both the
# download path and the asset file name, and the hash is re-computed.
{
  src = fetchTarball {
    url = "https://github.com/tmux/tmux/releases/download/3.4/tmux-3.4.tar.gz";
    sha256 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
  };
}

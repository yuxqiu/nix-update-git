# ignored: gitea.com answers archive downloads with HTTP 403 for any client (checked 2026-12-28); record again once it serves them
# Pinned fetchTarball with empty hash (SRI format) on Gitea archive URL.
# The # pin comment prevents version updates, but the empty hash
# should still be filled using the tarball URL.
{
  src = fetchTarball {
    # pin
    url = "https://gitea.com/gitea/act/archive/v0.261.6.tar.gz";
    hash = "";
  };
}

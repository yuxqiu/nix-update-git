# redact: new
# Pinned fetchpatch with curlOptsList.
# curlOptsList injects arbitrary curl flags that can change what gets
# downloaded, so this tool cannot compute the hash: the empty hash cannot
# be filled, and the run reports an error. # pin prevents version updates.
{
  patch = fetchpatch {
    # pin
    url = "https://github.com/yuxqiu/nix-update-git/commit/4b60d1ab5349af3a6f9d1b0797aa520b041e7eb3.patch";
    hash = "";
    curlOptsList = [
      "-H"
      "Accept: application/diff"
    ];
  };
}

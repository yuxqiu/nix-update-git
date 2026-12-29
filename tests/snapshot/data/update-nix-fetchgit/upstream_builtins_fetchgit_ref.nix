# redact: new
#
# Adapted from upstream test: test_builtins_fetchgit.in.nix
# builtins.fetchGit reads `ref` as the branch `refs/heads/<ref>`, so this
# tool leaves it alone: a newer tag name there would fetch nothing.
{
  src = builtins.fetchGit {
    url = "https://github.com/expipiplus1/update-nix-fetchgit";
    ref = "v0.2.1";
  };
}

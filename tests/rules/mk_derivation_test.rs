use super::common::{TestFile, TestRepo};
use predicates::prelude::*;
use predicates::str::{contains, is_empty};

#[test]
fn test_mk_derivation_detects_version_and_rev_update() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"));
}

#[test]
fn test_mk_derivation_no_update_when_version_is_latest() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "0000000000000000000000000000000000000000";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_mk_derivation_updates_when_rev_matches_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v1.0.0";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.rev"));
}

#[test]
fn test_mk_derivation_update_applies() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "0000000000000000000000000000000000000000";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    let updated = file.updated();
    assert!(
        updated.contains("v2.0.0"),
        "File should contain v2.0.0 after update, got: {}",
        updated
    );
}

#[test]
fn test_mk_derivation_pinned() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{ # pin
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_mk_derivation_with_pkgs_prefix() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = pkgs.stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"));
}

#[test]
fn test_mk_derivation_no_version_attr_skips() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_mk_derivation_version_not_version_string_skips() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "main";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_mk_derivation_hash_update() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "0000000000000000000000000000000000000000";
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.rev"))
        .stdout(contains("fetchgit.hash"));
}

#[test]
fn test_mk_derivation_interpolated_rev_updates_version_and_hash_only() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{version}}";
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_populates_empty_rev_and_hash_from_version() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "";
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("fetchgit.rev"))
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("mkDerivation.version").not());
}

#[test]
fn test_mk_derivation_empty_rev_rehashes_existing_hash() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "";
      hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("fetchgit.rev"))
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("mkDerivation.version").not());
}

#[test]
fn test_mk_derivation_empty_hash_with_matching_rev_updates_hash_only() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v1.0.0";
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("fetchgit.rev").not())
        .stdout(contains("mkDerivation.version").not());
}

#[test]
fn test_mk_derivation_updates_tag_and_version_when_tag_matches_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      tag = "v1.0.0";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.tag"));
}

#[test]
fn test_mk_derivation_leaves_a_builtins_fetch_git_ref_and_its_version_alone() {
    // `ref` names a branch: Nix reads it as `refs/heads/<ref>`.
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = builtins.fetchGit {{
      url = "{}";
      ref = "v1.0.0";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_mk_derivation_lambda_wrapped_detects_update() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v1.0.0";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.rev"));
}

#[test]
fn test_mk_derivation_lambda_wrapped_empty_rev_and_hash() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("fetchgit.rev"))
        .stdout(contains("fetchgit.hash"));
}

#[test]
fn test_mk_derivation_lambda_wrapped_interpolated_rev() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{finalAttrs.version}}";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_fetcher_excluded_from_lambda_wrapped_mk_derivation() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v1.0.0";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    let run = file.check();
    let stdout = String::from_utf8_lossy(&run.get_output().stdout);
    // The fetcher inside the lambda-wrapped mkDerivation is handled by the
    // mk-derivation rule alone: were the fetcher rule to process it too, the
    // same field would be changed twice.
    let fields: Vec<&str> = stdout
        .lines()
        .filter(|l| l.starts_with("    ") && !l.trim_start().starts_with(['-', '+']))
        .collect();
    let unique: std::collections::HashSet<&&str> = fields.iter().collect();
    assert_eq!(
        fields.len(),
        unique.len(),
        "a field is changed twice: {stdout}"
    );
    assert!(
        stdout.contains("mkDerivation.version"),
        "mk-derivation rule should detect version update, got: {}",
        stdout
    );
}

#[test]
fn test_mk_derivation_rec_lambda_dual_interpolation_bare_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // Both rec and finalAttrs are present; ${version} is valid
    // because rec allows bare self-references.
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: rec {{
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{version}}";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_rec_lambda_dual_interpolation_final_attrs_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // Both rec and finalAttrs are present; ${finalAttrs.version} is valid
    // because the lambda parameter provides the self-reference.
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: rec {{
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{finalAttrs.version}}";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_rec_and_final_attrs_together() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let sha = repo.head_sha();

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: rec {{
    name = "foo-${{version}}";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "{}";
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }});
}}"#,
        repo.path_str(),
        sha
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"));
}

#[test]
fn test_mk_derivation_rec_and_final_attrs_interpolated_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: rec {{
    name = "foo-${{version}}";
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{version}}";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        // rev is interpolated — should NOT produce a rev update, only version + hash
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_rec_and_final_attrs_interpolated_final_attrs_version() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: rec {{
    name = "foo-${{version}}";
    version = "1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = "v${{finalAttrs.version}}";
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        // rev is interpolated with finalAttrs.version — should NOT produce a rev update
        .stdout(contains("fetchgit.hash"))
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_pname_bare_ident_in_url() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // pname is used as a bare ident for the fetcher url
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    pname = "{path}";
    version = "1.0.0";
    src = fetchgit {{
      url = pname;
      rev = "v${{version}}";
      hash = "";
    }};
  }};
}}"#,
        path = repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_pname_interpolation_in_url() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // pname is used via string interpolation in the fetcher url
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    pname = "{path}";
    version = "1.0.0";
    src = fetchgit {{
      url = "${{pname}}";
      rev = "v${{version}}";
      hash = "";
    }};
  }};
}}"#,
        path = repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_pname_interpolation_lambda_wrapped() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // pname used via ${finalAttrs.pname} in lambda-wrapped mkDerivation
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    pname = "{path}";
    version = "1.0.0";
    src = fetchgit {{
      url = "${{finalAttrs.pname}}";
      rev = "v${{finalAttrs.version}}";
      hash = "";
    }};
  }});
}}"#,
        path = repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_multi_var_interpolated_rev() {
    let repo = TestRepo::new(&["foo-v1.0.0", "foo-v2.0.0"]);

    // rev uses both pname and version: rev = "${pname}-${version}"
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    pname = "foo";
    version = "v1.0.0";
    src = fetchgit {{
      url = "{path}";
      rev = "${{pname}}-${{version}}";
      hash = "";
    }};
  }};
}}"#,
        path = repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // rev is interpolated — should NOT produce a rev update
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_no_pname_skips_interpolated_url() {
    // Without rec or lambda, pname is not available for interpolation,
    // so url = "${pname}" should cause the call to be skipped.
    let _repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = r#"{
  foo = stdenv.mkDerivation {
    pname = "foo";
    version = "v1.0.0";
    src = fetchgit {
      url = "${pname}";
      rev = "v1.0.0";
      hash = "";
    };
  };
}"#;

    let file = TestFile::new("test.nix", nix_content);

    // No mkDerivation updates expected because url interpolation
    // is unresolved without rec/lambda self-reference.
    file.check().stdout(contains("mkDerivation.version").not());
}

#[test]
fn test_mk_derivation_ident_rev_updates_version_and_hash() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = version;
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // should NOT produce rev update (ident tracks version)
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_ident_rev_with_existing_hash() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = version;
      sha256 = "0nmyp5yrzl9dbq85wyiimsj9fklb8637a1936nw7zzvlnzkgh28n";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.sha256"));
}

#[test]
fn test_mk_derivation_ident_tag_updates_version_and_hash() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      tag = version;
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // should NOT produce tag update (ident tracks version)
        .stdout(contains("fetchgit.tag").not());
}

#[test]
fn test_mk_derivation_ident_rev_no_update_when_latest() {
    let repo = TestRepo::new(&["v1.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation rec {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = version;
      hash = "";
    }};
  }};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version").not());
}

#[test]
fn test_mk_derivation_ident_rev_lambda_wrapped_dotted() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = finalAttrs.version;
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        .stdout(contains("mkDerivation.version"))
        .stdout(contains("fetchgit.hash"))
        // should NOT produce rev update (dotted ident tracks version)
        .stdout(contains("fetchgit.rev").not());
}

#[test]
fn test_mk_derivation_ident_rev_lambda_no_rec_bare_version_unresolved() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    // Without rec, bare `version` is not in scope inside the lambda,
    // so `rev = version;` should cause the fetcher call to be skipped.
    let nix_content = format!(
        r#"{{
  foo = stdenv.mkDerivation (finalAttrs: {{
    version = "v1.0.0";
    src = fetchgit {{
      url = "{}";
      rev = version;
      hash = "";
    }};
  }});
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("test.nix", &nix_content);

    file.check()
        .success()
        // bare ident 'version' should not resolve without rec
        .stdout(contains("mkDerivation.version").not());
}

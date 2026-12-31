use super::common::{TestFile, TestRepo, nix_update_git};
use predicates::str::{contains, is_empty};

#[test]
fn test_flake_input_no_ref() {
    let flake_content = r#"{
  inputs = {
    nixpkgs = {
      url = "github:NixOS/nixpkgs";
    };
  };

  outputs = { self, nixpkgs }: {};
}"#;
    let file = TestFile::new("flake.nix", flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_flake_input_with_non_version_ref() {
    let flake_content = r#"{
  inputs = {
    nixpkgs = {
      type = "git";
      url = "https://github.com/NixOS/nixpkgs";
      ref = "main";
    };
  };

  outputs = { self, nixpkgs }: {};
}"#;
    let file = TestFile::new("flake.nix", flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_non_flake_file() {
    let nix_content = r"let pkgs = import <nixpkgs> {}; in pkgs.hello";
    let file = TestFile::new("hello.nix", nix_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_flake_input_detects_version_update() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = {{
      type = "git";
      url = "git+file://{}";
      ref = "v1.0.0";
    }};
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    file.check()
        .success()
        .stdout(contains("inputs.mylib.ref"))
        .stdout(contains("v1.0.0"))
        .stdout(contains("v2.0.0"));
}

#[test]
fn test_flake_input_pinned() {
    let flake_content = r#"{
  inputs = {
    nixpkgs = { # pin
      type = "git";
      url = "https://github.com/NixOS/nixpkgs";
      ref = "v1.0.0";
    };
  };

  outputs = { self, nixpkgs }: {};
}"#;
    let file = TestFile::new("flake.nix", flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_flake_input_pinned_on_ref() {
    let flake_content = r#"{
  inputs = {
    nixpkgs = {
      type = "git";
      url = "https://github.com/NixOS/nixpkgs";
      ref = "v1.0.0"; # pin
    };
  };

  outputs = { self, nixpkgs }: {};
}"#;
    let file = TestFile::new("flake.nix", flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_flake_input_dotted_form() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let flake_content = format!(
        r#"{{
  inputs.mylib.type = "git";
  inputs.mylib.url = "git+file://{}";
  inputs.mylib.ref = "v1.0.0";

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    file.check().success().stdout(contains("inputs.mylib.ref"));
}

#[test]
fn test_flake_input_inline_ref_github() {
    let repo = TestRepo::new(&["v0.6.0", "v0.7.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = {{
      url = "git+file://{}?ref=v0.6.0";
    }};
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    file.check()
        .success()
        .stdout(contains("inputs.mylib.url"))
        .stdout(contains("v0.6.0"))
        .stdout(contains("v0.7.0"));
}

#[test]
fn test_flake_input_inline_ref_bare_string() {
    let repo = TestRepo::new(&["v0.6.0", "v0.7.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = "git+file://{}?ref=v0.6.0";
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    file.check()
        .success()
        .stdout(contains("inputs.mylib.url"))
        .stdout(contains("v0.6.0"))
        .stdout(contains("v0.7.0"));
}

#[test]
fn test_flake_input_inline_ref_no_update() {
    let repo = TestRepo::new(&["v0.6.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = {{
      url = "git+file://{}?ref=v0.6.0";
    }};
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_flake_input_inline_ref_pinned() {
    let flake_content = r#"{
  inputs = {
    nix-flatpak = { # pin
      url = "github:gmodena/nix-flatpak/?ref=v0.6.0";
    };
  };

  outputs = { self, nix-flatpak }: {};
}"#;
    let file = TestFile::new("flake.nix", flake_content);

    file.check().success().stdout(is_empty());
}

#[test]
fn test_update_mode_ref() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = {{
      type = "git";
      url = "git+file://{}";
      ref = "v1.0.0";
    }};
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    let updated = file.updated();
    assert!(
        updated.contains("v2.0.0"),
        "File should contain v2.0.0 after update, got: {}",
        updated
    );
    assert!(
        !updated.contains("\"v1.0.0\""),
        "File should no longer contain \"v1.0.0\" after update, got: {}",
        updated
    );
}

#[test]
fn test_update_mode_inline_ref() {
    let repo = TestRepo::new(&["v0.6.0", "v0.7.0"]);

    let flake_content = format!(
        r#"{{
  inputs = {{
    mylib = {{
      url = "git+file://{}?ref=v0.6.0";
    }};
  }};

  outputs = {{ self, mylib }}: {{}};
}}"#,
        repo.path_str()
    );

    let file = TestFile::new("flake.nix", &flake_content);

    let updated = file.updated();
    assert!(
        updated.contains("v0.7.0"),
        "File should contain v0.7.0 after update, got: {}",
        updated
    );
}

/// The file of issue #22: a flake-parts module declaring its own input.
#[test]
fn test_flake_file_input_is_updated_in_place() {
    let repo = TestRepo::new(&["v1.0.0", "v2.0.0"]);
    let content = |version: &str| {
        format!(
            r#"{{
  flake-file.inputs.mylib = {{ ... }}: {{
    url = "git+file://{}?ref={version}";
    inputs.nixpkgs.follows = "nixpkgs";
  }};

  flake.homeModules.mylib =
    {{ inputs, ... }}:
    {{
      imports = [ inputs.mylib.homeManagerModules.default ];
    }};
}}"#,
            repo.path_str()
        )
    };
    let file = TestFile::new("mylib.nix", &content("v1.0.0"));

    file.check().success().stdout(is_empty());
    nix_update_git()
        .args(["update", "--rule", "flake-file"])
        .arg(&file.path)
        .assert()
        .success()
        .stdout(contains("flake-file.inputs.mylib.url"));
    assert_eq!(file.read(), content("refs/tags/v2.0.0"));
}

/// The input of issue #24: a directive limits the tags it moves to.
#[test]
fn test_flake_input_follow_semver_stays_in_range() {
    let repo = TestRepo::new(&["v1.0.0", "v1.2.0", "v2.0.0"]);
    let content = |version: &str| {
        format!(
            "{{\n  inputs.mylib.url = \"git+file://{}?ref={version}\"; # follow:semver ^1.0\n}}\n",
            repo.path_str()
        )
    };
    let file = TestFile::new("flake.nix", &content("v1.0.0"));
    assert_eq!(file.updated(), content("refs/tags/v1.2.0"));
}

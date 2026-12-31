//! Flake inputs (`inputs.NAME.url`, or `inputs.NAME.owner` and
//! `inputs.NAME.repo`, with the ref in `inputs.NAME.ref` or in the URL's
//! `?ref=`).
//!
//! A version ref moves to the newest tag, and any ref to the tag or branch a
//! `# follow:` directive picks.
//!
//! They are read from a flake, and from a module that sets the option
//! `flake-file.inputs` of flake-file (<https://github.com/denful/flake-file>),
//! which generates a flake's inputs from it.

use std::collections::HashMap;

use percent_encoding::percent_decode_str;

use crate::forge::strip_url_scheme;
use crate::parser::{AttrPath, NixNode, TextRange};
use crate::remote::{RefKind, RefTemplate, Refs, Remote, without_tag_namespace};
use crate::rules::follow::{RefPolicy, Target, VersionPolicy};
use crate::rules::plan;
use crate::rules::traits::{CheckResult, Problem, Update, UpdateRule};
use crate::utils::VersionDetector;

/// A `git+` flake URL scheme and the URL scheme `git` reads the repository
/// with (none for a local path).
struct GitScheme {
    flake: &'static str,
    remote: &'static str,
}

const GIT_SCHEMES: &[GitScheme] = &[
    GitScheme {
        flake: "git+https://",
        remote: "https://",
    },
    GitScheme {
        flake: "git+ssh://",
        remote: "ssh://",
    },
    GitScheme {
        flake: "git+http://",
        remote: "http://",
    },
    GitScheme {
        flake: "git+file://",
        remote: "",
    },
];

/// A forge's `scheme:owner/repo` flake shorthand.
struct FlakeForge {
    scheme: &'static str,
    /// The host a shorthand without `?host=` names.
    default_host: &'static str,
}

/// The shorthands of Nix's `src/libfetchers/github.cc` (`GitHubInputScheme`,
/// `GitLabInputScheme`, `SourceHutInputScheme`), each with its default host.
/// Nix builds each repository URL as `https://<host>/<owner>/<repo>`, with
/// owner and repo as written.
const FLAKE_FORGES: &[FlakeForge] = &[
    FlakeForge {
        scheme: "github",
        default_host: "github.com",
    },
    FlakeForge {
        scheme: "gitlab",
        default_host: "gitlab.com",
    },
    FlakeForge {
        scheme: "sourcehut",
        default_host: "git.sr.ht",
    },
];

/// The repository a flake URL names.
enum FlakeRepo {
    /// A `scheme:owner/repo` shorthand of a forge in `FLAKE_FORGES`.
    Forge {
        forge: &'static FlakeForge,
        owner: String,
        repo: String,
    },
    /// A `git+` URL; `location` is what follows the scheme, before `?`.
    Git {
        scheme: &'static GitScheme,
        location: String,
    },
}

/// A flake URL this rule reads, or the attributes that say the same: its
/// repository and its query parameters other than `ref=`.
struct FlakeUrl {
    repo: FlakeRepo,
    /// The query parameters other than `ref=`, in order.
    params: Vec<String>,
}

impl FlakeUrl {
    /// The URL and the value of its `ref=` parameter, or `None` for a URL
    /// that is no forge shorthand or `git+` URL.
    fn parse(url: &str) -> Option<(Self, Option<String>)> {
        let url = url.trim();
        let (base, query) = match url.split_once('?') {
            Some((base, query)) => (base, Some(query)),
            None => (url, None),
        };
        let repo = if let Some((forge, rest)) = FLAKE_FORGES
            .iter()
            .find_map(|forge| Some((forge, base.strip_prefix(forge.scheme)?.strip_prefix(':')?)))
        {
            let rest = if query.is_some() {
                rest.trim_end_matches('/')
            } else {
                rest
            };
            let (owner, repo) = rest.split_once('/')?;
            FlakeRepo::Forge {
                forge,
                owner: owner.to_string(),
                repo: repo.to_string(),
            }
        } else {
            let (scheme, location) = GIT_SCHEMES
                .iter()
                .find_map(|scheme| Some((scheme, base.strip_prefix(scheme.flake)?)))?;
            FlakeRepo::Git {
                scheme,
                location: location.to_string(),
            }
        };
        let mut inline_ref = None;
        let mut params = Vec::new();
        for param in query.into_iter().flat_map(|query| query.split('&')) {
            match param.strip_prefix("ref=") {
                Some(value) => inline_ref = Some(value.to_string()),
                None => params.push(param.to_string()),
            }
        }
        Some((Self { repo, params }, inline_ref))
    }

    /// The same URL with its ref set to `new_ref`, as the first parameter.
    fn with_ref(&self, new_ref: &str) -> String {
        let base = match &self.repo {
            FlakeRepo::Forge { forge, owner, repo } => {
                format!("{}:{owner}/{repo}", forge.scheme)
            }
            FlakeRepo::Git { scheme, location } => format!("{}{location}", scheme.flake),
        };
        let query = std::iter::once(format!("ref={new_ref}"))
            .chain(self.params.iter().cloned())
            .collect::<Vec<_>>()
            .join("&");
        format!("{base}?{query}")
    }

    /// Whether the URL names the commit Nix fetches, whatever its ref.
    fn has_rev(&self) -> bool {
        self.params.iter().any(|param| param.starts_with("rev="))
    }

    /// How a ref written `written` names `target`; the commit is in
    /// `flake.lock`. Nix reads the ref of a remote `git+` URL that does not
    /// start with `refs/` as a branch (`refs/heads/<ref>`,
    /// `src/libfetchers/git.cc`), so on a `git+` URL a tag is written in full.
    /// Anything else keeps the form written: GitHub and GitLab resolve both,
    /// `SourceHut` only the bare name.
    fn ref_to(&self, written: &str, target: &Target) -> String {
        let (kind, name) = match target {
            Target::Tag { name, .. } => (RefKind::Tag, name),
            Target::Branch { name, .. } => (RefKind::Branch, name),
        };
        let git_tag = kind == RefKind::Tag && matches!(self.repo, FlakeRepo::Git { .. });
        if git_tag || written.starts_with("refs/") {
            format!("{}{name}", kind.namespace())
        } else {
            name.clone()
        }
    }

    /// Whether a forge shorthand names its ref in the path
    /// (`github:owner/repo/main`), where this rule does not write.
    fn has_ref_in_path(&self) -> bool {
        matches!(&self.repo, FlakeRepo::Forge { repo, .. } if repo.contains('/'))
    }

    /// The URL `git ls-remote` reads the repository from. For a forge
    /// shorthand it is the repository Nix fetches: on the `?host=` host,
    /// with the host, owner and repo percent-decoded
    /// (`gitlab:group%2Fsub/repo` names `group/sub/repo`).
    fn remote_url(&self) -> String {
        match &self.repo {
            FlakeRepo::Forge { forge, owner, repo } => {
                let decode =
                    |segment: &str| percent_decode_str(segment).decode_utf8_lossy().into_owned();
                let host = self
                    .params
                    .iter()
                    .find_map(|param| param.strip_prefix("host="))
                    .map_or_else(|| forge.default_host.to_string(), decode);
                format!("https://{host}/{}/{}", decode(owner), decode(repo))
            }
            FlakeRepo::Git { scheme, location } => format!("{}{location}", scheme.remote),
        }
    }

    fn display_target(&self) -> String {
        match &self.repo {
            FlakeRepo::Forge { .. } => strip_url_scheme(&self.remote_url()).to_string(),
            FlakeRepo::Git { location, .. } => location.clone(),
        }
    }
}

/// A string attribute value and its range.
struct SourceValue {
    value: String,
    range: TextRange,
}

/// Where an input's version ref is written.
enum RefLocation {
    /// `inputs.NAME.ref`.
    Attr(SourceValue),
    /// The `?ref=` of the URL at `url_range`; `""` when it has none, which
    /// only a `# follow:` adds.
    InUrl {
        written: String,
        url_range: TextRange,
    },
}

impl RefLocation {
    /// The ref as written.
    fn written(&self) -> &str {
        match self {
            Self::Attr(attr) => &attr.value,
            Self::InUrl { written, .. } => written,
        }
    }

    /// The ref without `refs/tags/`.
    fn current(&self) -> &str {
        without_tag_namespace(self.written())
    }
}

/// An input this rule reads: a repository it understands, and where its ref is
/// written.
struct InputDef {
    /// The path edit labels name it by: `inputs.NAME`,
    /// `flake-file.inputs.NAME`.
    path: String,
    flake_url: FlakeUrl,
    version: RefLocation,
    policy: RefPolicy,
}

/// The `type` of an input written as attributes, which decides how Nix reads
/// the others (`parseFlakeInput`, `src/libflake/flake.cc`).
#[derive(Default, Clone, Copy)]
enum InputType {
    /// None: `url` is a flake URL, and Nix refuses a `ref` next to it.
    #[default]
    Unset,
    /// `"git"`: `url` is the URL of the repository, with or without `git+`.
    Git,
    /// The scheme of a forge (`"github"`): `owner`, `repo` and `host` name the
    /// repository, and there is no `url` (`GitArchiveInputScheme`,
    /// `src/libfetchers/github.cc`).
    Forge(&'static FlakeForge),
    /// Any other, which this rule does not read.
    Other,
}

/// The `host` of an input written as attributes.
#[derive(Default)]
enum HostAttr {
    /// The forge's default host.
    #[default]
    Unset,
    Str(String),
    /// Set to an expression, so the repository is unknown.
    Unreadable,
}

/// The attributes found for one input, before they are known to make
/// an input this rule reads.
#[derive(Default)]
struct InputEntries {
    input_type: InputType,
    url: Option<SourceValue>,
    ref_attr: Option<SourceValue>,
    owner: Option<SourceValue>,
    repo: Option<SourceValue>,
    host: HostAttr,
    has_rev_attr: bool,
    /// The attributes whose comments give the input's policy.
    policy_nodes: Vec<NixNode>,
}

impl InputEntries {
    /// Where the input is in the file: at its URL, or else at its first
    /// attribute.
    fn position(&self) -> Option<usize> {
        let node = || self.policy_nodes.first().map(NixNode::text_range);
        let range = self.url.as_ref().map(|url| url.range).or_else(node)?;
        Some(range.start)
    }

    /// The repository that `owner`, `repo` and `host` name on `forge`, or
    /// `None` when one of them is missing or an expression.
    fn forge_url(&self, forge: &'static FlakeForge) -> Option<FlakeUrl> {
        let params = match &self.host {
            HostAttr::Unset => Vec::new(),
            HostAttr::Str(host) => vec![format!("host={host}")],
            HostAttr::Unreadable => return None,
        };
        Some(FlakeUrl {
            repo: FlakeRepo::Forge {
                forge,
                owner: self.owner.as_ref()?.value.clone(),
                repo: self.repo.as_ref()?.value.clone(),
            },
            params,
        })
    }

    /// The repository, and the ref its URL holds or can take; or why this rule
    /// does not read the input.
    fn repository(&self) -> Result<(FlakeUrl, Option<RefLocation>), &'static str> {
        let url = || {
            self.url
                .as_ref()
                .ok_or("which has no `url` written as a string")
        };
        let parse =
            |url: &str| FlakeUrl::parse(url).ok_or("whose URL names no repository this tool reads");
        let in_url = |written, url: &SourceValue| RefLocation::InUrl {
            written,
            url_range: url.range,
        };
        match self.input_type {
            InputType::Forge(forge) => {
                let flake_url = self
                    .forge_url(forge)
                    .ok_or("whose `owner`, `repo` or `host` is not written as a string")?;
                Ok((flake_url, None))
            }
            InputType::Unset => {
                let url = url()?;
                let (flake_url, written) = parse(&url.value)?;
                if flake_url.has_ref_in_path() {
                    return Err("which names its ref in the path; write it as `?ref=`");
                }
                Ok((flake_url, Some(in_url(written.unwrap_or_default(), url))))
            }
            InputType::Git => {
                let url = url()?;
                if url.value.starts_with("git+") {
                    let (flake_url, written) = parse(&url.value)?;
                    return Ok((flake_url, written.map(|written| in_url(written, url))));
                }
                // An edit of the URL would add the `git+`, so only the `ref`
                // attribute is moved.
                let (flake_url, _) = parse(&format!("git+{}", url.value))?;
                Ok((flake_url, None))
            }
            InputType::Other => Err("whose `type` this tool does not read"),
        }
    }

    /// The input, or `None` when this rule does not read it: no repository it
    /// knows, nowhere to write a ref, or a `rev`. A `# follow:` on it is then
    /// a problem, and so is a `ref` Nix refuses.
    fn into_input(self, path: String) -> Result<Option<InputDef>, Problem> {
        let nodes: Vec<&NixNode> = self.policy_nodes.iter().collect();
        let policy = RefPolicy::read(&nodes)?;
        if matches!(self.input_type, InputType::Unset)
            && self.url.is_some()
            && self.ref_attr.is_some()
        {
            return Err(Problem::FlakeRefWithoutType { input: path });
        }
        let read = self.repository().and_then(|(flake_url, in_url)| {
            if self.has_rev_attr || flake_url.has_rev() {
                return Err("which its `rev` keeps at a commit");
            }
            let version = self.ref_attr.map(RefLocation::Attr).or(in_url);
            Ok((flake_url, version.ok_or("which has no `ref`")?))
        });
        match read {
            Ok((flake_url, version)) => Ok(Some(InputDef {
                path,
                flake_url,
                version,
                policy,
            })),
            Err(why) if matches!(policy, RefPolicy::Follow(_)) => Err(Problem::FollowUnsupported {
                on: format!("the flake input '{path}', {why}"),
            }),
            Err(_) => Ok(None),
        }
    }
}

/// Where a module sets flake-file's inputs. Only this option is read: an
/// `inputs` under any other name need not hold flake inputs.
const MODULE_INPUTS: &[&[&str]] = &[
    &["flake-file", "inputs"],
    &["config", "flake-file", "inputs"],
];

/// The functions of nixpkgs' `lib/modules.nix` that give a definition a
/// priority or a condition, with their number of arguments. The last one is
/// the value defined.
const DEFINITION_WRAPPERS: &[(&str, usize)] = &[
    ("mkDefault", 1),
    ("mkForce", 1),
    ("mkOverride", 2),
    ("mkIf", 2),
];

/// The value `value` defines: what the `DEFINITION_WRAPPERS` around it hold.
fn defined_value(value: &NixNode) -> NixNode {
    definition_layers(value)
        .last()
        .expect("the layers start with the value itself")
}

/// `value`, and what each of the `DEFINITION_WRAPPERS` around the value it
/// defines wraps, down to that value.
fn definition_layers(value: &NixNode) -> impl Iterator<Item = NixNode> {
    std::iter::successors(Some(value.clone()), |layer| {
        layer.last_argument_of(DEFINITION_WRAPPERS)
    })
}

/// What declares the inputs a `FlakeInputRule` reads.
pub enum InputSource {
    /// A flake's own `inputs`, unless the flake is generated.
    Flake,
    /// A module's `MODULE_INPUTS`.
    FlakeFileModule,
}

/// Every input of `source` in the file this rule reads, or its problem
/// ([`InputEntries::into_input`]), in the order they appear
/// ([`InputEntries::position`]). An `inputs` nested elsewhere (a module's
/// `specialArgs`, say) is no flake input.
fn collect_inputs(source: &InputSource, root: &NixNode) -> Vec<Result<InputDef, Problem>> {
    let mut entries = HashMap::new();
    match source {
        InputSource::Flake => {
            if let Some(flake) = flake_attr_set(root)
                && !is_generated(root)
            {
                add_inputs(&mut entries, "inputs", &flake, &["inputs"]);
            }
        }
        InputSource::FlakeFileModule => {
            if let Some(module) = file_expression(root).and_then(|expr| expr.result_attr_set()) {
                for path in MODULE_INPUTS {
                    add_inputs(&mut entries, &path.join("."), &module, path);
                }
            }
        }
    }
    let mut entries: Vec<_> = entries.into_iter().collect();
    entries.sort_by_key(|(_, entries)| entries.position());
    entries
        .into_iter()
        .filter_map(|(path, entries)| entries.into_input(path).transpose())
        .collect()
}

/// Records, under their path, the inputs of the attribute set `inputs_path`,
/// which is found from `attr_set` at `remaining`, whether written as one path
/// (`a.b = ...`) or as nested sets (`a = { b = ...; }`).
fn add_inputs(
    entries: &mut HashMap<String, InputEntries>,
    inputs_path: &str,
    attr_set: &NixNode,
    remaining: &[&str],
) {
    for node in attr_set.children() {
        // A computed key cannot be told to be on the path.
        let Some(AttrPath::Static(segments)) = node.attr_path() else {
            continue;
        };
        let shared = segments.len().min(remaining.len());
        if segments[..shared] != remaining[..shared] {
            continue;
        }
        if let [name, attrs @ ..] = &segments[shared..] {
            let input = entries.entry(format!("{inputs_path}.{name}")).or_default();
            add_input_entry(input, attrs, &node);
        } else if let Some(value) = node.attr_value().map(|value| defined_value(&value))
            && value.kind() == rnix::SyntaxKind::NODE_ATTR_SET
        {
            add_inputs(entries, inputs_path, &value, &remaining[shared..]);
        }
    }
}

/// The value of `node` when it is a plain string.
fn string_value(node: &NixNode) -> Option<SourceValue> {
    Some(SourceValue {
        value: node.pure_string_content()?,
        range: node.text_range(),
    })
}

/// Records `entry`, an attribute of the input `input` whose path after the
/// input's name is `path`: `NAME = "url"`, `NAME = { url = ...; ref = ...; }`,
/// or `NAME.url`/`NAME.ref = "..."`. The set may be what a function returns
/// (`NAME = { ... }: { url = ...; }`), as in a module's submodule option, and
/// any of the values may be in `DEFINITION_WRAPPERS`. A `url` or `ref` given
/// more than once keeps its first definition, whatever the form.
fn add_input_entry(input: &mut InputEntries, path: &[String], entry: &NixNode) {
    input.policy_nodes.push(entry.clone());
    let Some(value) = entry.attr_value() else {
        return;
    };
    let defined = defined_value(&value);
    match path {
        [] => {
            input.policy_nodes.extend(definition_layers(&value));
            if let Some(attr_set) = defined.result_attr_set() {
                for attr in attr_set.children() {
                    if let Some(AttrPath::Static(path)) = attr.attr_path() {
                        add_input_entry(input, &path, &attr);
                    } else {
                        input.policy_nodes.push(attr);
                    }
                }
                input.policy_nodes.push(attr_set);
            } else {
                keep_first(&mut input.url, string_value(&defined));
            }
        }
        [attr] => {
            let slot = match attr.as_str() {
                "type" => {
                    input.input_type = match defined.pure_string_content().as_deref() {
                        Some("git") => InputType::Git,
                        Some(name) => FLAKE_FORGES
                            .iter()
                            .find(|forge| forge.scheme == name)
                            .map_or(InputType::Other, InputType::Forge),
                        None => InputType::Other,
                    };
                    return;
                }
                "host" => {
                    input.host = defined
                        .pure_string_content()
                        .map_or(HostAttr::Unreadable, HostAttr::Str);
                    return;
                }
                "rev" => {
                    input.has_rev_attr = true;
                    return;
                }
                "url" => &mut input.url,
                "ref" => &mut input.ref_attr,
                "owner" => &mut input.owner,
                "repo" => &mut input.repo,
                // Another attribute's value (`inputs.NAME.inputs = { ... }`)
                // holds comments about other inputs.
                _ => return,
            };
            keep_first(slot, string_value(&defined));
            input.policy_nodes.extend(definition_layers(&value));
        }
        _ => {}
    }
}

/// Sets `slot` to `value` unless an earlier definition already set it.
fn keep_first(slot: &mut Option<SourceValue>, value: Option<SourceValue>) {
    if slot.is_none() {
        *slot = value;
    }
}

/// Whether this rule updates `input`: it is not pinned, and its ref is a
/// version (not a branch) unless a `# follow:` picks it.
fn is_tracked(input: &InputDef) -> bool {
    match input.policy {
        RefPolicy::Version(VersionPolicy::Pinned) => false,
        RefPolicy::Version(VersionPolicy::Latest) => {
            VersionDetector::is_version(input.version.current())
        }
        RefPolicy::Follow(_) => true,
    }
}

/// The edit moving `input` to what its policy picks from the refs of its
/// repository at `git_url`, or `None` when it stays.
fn decide(input: &InputDef, refs: &Refs, git_url: &str) -> Result<Option<Update>, Problem> {
    let written = input.version.written();
    let new_ref = input
        .policy
        .target(written, &RefTemplate::default(), refs, git_url)?
        .map(|target| input.flake_url.ref_to(written, &target))
        .filter(|new_ref| new_ref != written);
    Ok(new_ref.map(|new_ref| match &input.version {
        RefLocation::Attr(attr) => Update::string_literal(&input.path, "ref", &new_ref, attr.range),
        RefLocation::InUrl { url_range, .. } => Update::string_literal(
            &input.path,
            "url",
            &input.flake_url.with_ref(&new_ref),
            *url_range,
        ),
    }))
}

/// Whether a program wrote this file, so an edit is lost when it writes it
/// again: a comment outside the file's expression says `do not edit`, in any
/// case and with spaces or hyphens, as generators mark their output
/// (flake-file: `# DO-NOT-EDIT. This file was auto-generated using ...`).
fn is_generated(root: &NixNode) -> bool {
    root.has_comment(|comment| {
        comment
            .to_lowercase()
            .replace('-', " ")
            .contains("do not edit")
    })
}

/// The file's whole expression, inside any parentheses.
fn file_expression(root: &NixNode) -> Option<NixNode> {
    Some(root.children().into_iter().next()?.without_parens())
}

/// The attribute set a flake is: the file's whole expression. A file whose
/// expression is anything else (a function, a `let`) is no flake, as Nix
/// refuses one.
fn flake_attr_set(root: &NixNode) -> Option<NixNode> {
    file_expression(root).filter(|expr| expr.kind() == rnix::SyntaxKind::NODE_ATTR_SET)
}

/// Moves the version refs of the inputs its source declares.
pub struct FlakeInputRule(pub InputSource);

impl UpdateRule for FlakeInputRule {
    fn matches(&self, node: &NixNode) -> bool {
        node.kind() == rnix::SyntaxKind::NODE_ROOT
    }

    fn check(&self, node: &NixNode, remote: &dyn Remote) -> CheckResult {
        let mut result = CheckResult::empty();
        for input in collect_inputs(&self.0, node) {
            let target = input
                .as_ref()
                .ok()
                .map(|input| input.flake_url.display_target());
            let edits = input.and_then(|input| {
                if !is_tracked(&input) {
                    return Ok(Vec::new());
                }
                let git_url = input.flake_url.remote_url();
                let refs = plan::refs(remote, &git_url)?;
                Ok(decide(&input, &refs, &git_url)?.into_iter().collect())
            });
            result.extend(CheckResult::of_source(edits, target));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::GitRef;
    use crate::rules::plan::test_support::{FixedRemote, refs};

    fn parse(url: &str) -> FlakeUrl {
        FlakeUrl::parse(url).unwrap().0
    }

    fn forge_parts(url: &FlakeUrl) -> (&'static str, &str, &str) {
        match &url.repo {
            FlakeRepo::Forge { forge, owner, repo } => (forge.scheme, owner, repo),
            FlakeRepo::Git { .. } => panic!("expected a forge shorthand"),
        }
    }

    #[test]
    fn forge_shorthands_name_owner_repo_and_ref() {
        for (url, parts, inline_ref) in [
            ("github:NixOS/nixpkgs", ("github", "NixOS", "nixpkgs"), None),
            (
                "gitlab:foo/bar?ref=v1.0.0",
                ("gitlab", "foo", "bar"),
                Some("v1.0.0"),
            ),
            (
                "sourcehut:~user/repo?ref=v2.0",
                ("sourcehut", "~user", "repo"),
                Some("v2.0"),
            ),
            (
                "github:gmodena/nix-flatpak/?ref=v0.6.0",
                ("github", "gmodena", "nix-flatpak"),
                Some("v0.6.0"),
            ),
            ("github:owner/repo/", ("github", "owner", "repo/"), None),
        ] {
            let (parsed, parsed_ref) = FlakeUrl::parse(url).unwrap();
            assert_eq!(forge_parts(&parsed), parts, "{url}");
            assert_eq!(parsed_ref.as_deref(), inline_ref, "{url}");
        }
    }

    #[test]
    fn git_urls_name_the_remote_git_reads() {
        for (url, remote, target) in [
            (
                "git+https://example.com/repo.git?ref=v1.0",
                "https://example.com/repo.git",
                "example.com/repo.git",
            ),
            (
                "git+ssh://git@example.com/repo.git",
                "ssh://git@example.com/repo.git",
                "git@example.com/repo.git",
            ),
            ("git+file:///tmp/repo", "/tmp/repo", "/tmp/repo"),
            (
                "sourcehut:~user/repo",
                "https://git.sr.ht/~user/repo",
                "git.sr.ht/~user/repo",
            ),
            (
                "sourcehut:user/repo",
                "https://git.sr.ht/user/repo",
                "git.sr.ht/user/repo",
            ),
            (
                "gitlab:GNOME/foo?host=gitlab.gnome.org&ref=v1.0",
                "https://gitlab.gnome.org/GNOME/foo",
                "gitlab.gnome.org/GNOME/foo",
            ),
            (
                "gitlab:veloren%2Fdev/veloren?ref=v0.15.0",
                "https://gitlab.com/veloren/dev/veloren",
                "gitlab.com/veloren/dev/veloren",
            ),
            (
                "github:o/r?host=ghe.example.com",
                "https://ghe.example.com/o/r",
                "ghe.example.com/o/r",
            ),
            (
                "github:o/r?host=ghe.example.com%3A8443",
                "https://ghe.example.com:8443/o/r",
                "ghe.example.com:8443/o/r",
            ),
            (
                "sourcehut:~user/repo?host=git.example.org",
                "https://git.example.org/~user/repo",
                "git.example.org/~user/repo",
            ),
        ] {
            let parsed = parse(url);
            assert_eq!(parsed.remote_url(), remote, "{url}");
            assert_eq!(parsed.display_target(), target, "{url}");
        }
    }

    #[test]
    fn a_local_path_reaches_git_verbatim() {
        // `git ls-remote` gets `--` before the URL, so a path starting with
        // `-` is no option; parsing must keep it as written.
        assert_eq!(
            parse("git+file://-upload-pack=evil").remote_url(),
            "-upload-pack=evil"
        );
    }

    #[test]
    fn other_urls_are_not_read() {
        assert!(FlakeUrl::parse("https://example.com/repo").is_none());
        assert!(FlakeUrl::parse("path:./sub").is_none());
    }

    #[test]
    fn with_ref_sets_the_ref_first_and_keeps_the_other_parameters() {
        for (url, new_url) in [
            (
                "github:gmodena/nix-flatpak/?ref=v0.6.0",
                "github:gmodena/nix-flatpak?ref=v0.7.0",
            ),
            ("github:NixOS/nixpkgs", "github:NixOS/nixpkgs?ref=v0.7.0"),
            (
                "git+https://example.com/repo.git?submodules=true&ref=v1.0",
                "git+https://example.com/repo.git?ref=v0.7.0&submodules=true",
            ),
            (
                "git+ssh://git@example.com/repo.git?ref=main",
                "git+ssh://git@example.com/repo.git?ref=v0.7.0",
            ),
            (
                "git+file:///tmp/repo?ref=v1",
                "git+file:///tmp/repo?ref=v0.7.0",
            ),
        ] {
            assert_eq!(parse(url).with_ref("v0.7.0"), new_url, "{url}");
        }
    }

    /// What `check` decides for the one input of `source`.
    fn decide_input(
        source: &str,
        tags: &[(&str, &str)],
    ) -> Result<Option<(String, String)>, Problem> {
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let input = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .chain(collect_inputs(&InputSource::FlakeFileModule, &root))
            .next()
            .unwrap()?;
        if !is_tracked(&input) {
            return Ok(None);
        }
        Ok(decide(&input, &refs(tags), "url")?
            .map(|update| (update.field().to_string(), update.replacement().to_string())))
    }

    #[test]
    fn only_the_top_level_inputs_are_flake_inputs() {
        let source = r#"{
          inputs.a.url = "github:o/a?ref=v1.0";
          outputs = _: { specialArgs = { inputs.b = { # follow:branch main
            url = "github:o/b?ref=v1.0"; }; }; };
        }"#;
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let names: Vec<String> = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .map(|input| input.unwrap().path)
            .collect();
        assert_eq!(names, ["inputs.a"]);
    }

    #[test]
    fn a_file_that_is_not_an_attribute_set_has_no_flake_inputs() {
        for source in [
            r#"let x = { inputs.a.url = "github:o/a?ref=v1.0"; }; in x"#,
            r#"{ pkgs }: { inputs.a.url = "github:o/a?ref=v1.0"; }"#,
        ] {
            let root = crate::parser::NixFile::parse(source).unwrap().root_node();
            assert!(
                collect_inputs(&InputSource::Flake, &root).is_empty(),
                "{source}"
            );
        }
    }

    #[test]
    fn parenthesized_inputs_and_values_are_read() {
        let source = r#"{
          inputs = ({ a.url = ("github:o/a?ref=v1.0"); b = ({ type = "git"; url = "https://example.com/b"; ref = "v1.0"; }); });
        }"#;
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let mut names: Vec<String> = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .map(|input| input.unwrap().path)
            .collect();
        names.sort();
        assert_eq!(names, ["inputs.a", "inputs.b"]);
    }

    #[test]
    fn a_pin_in_the_parentheses_around_an_input_pins_it() {
        for source in [
            "{ inputs.a = ( # pin\n { type = \"git\"; url = \"https://example.com/a\"; ref = \"v1.0\"; }); }",
            "{ inputs.a.url = ( # pin\n \"github:o/a?ref=v1.0\"); }",
        ] {
            assert_eq!(
                decide_input(source, &[("v1.1", "2")]).unwrap(),
                None,
                "{source}"
            );
        }
    }

    #[test]
    fn comments_in_an_inputs_sub_inputs_do_not_mark_the_input() {
        let source = "{ inputs.hm.url = \"github:o/hm?ref=v1.0\";\n  inputs.hm.inputs = {\n    # follow: the root nixpkgs\n    nixpkgs.follows = \"nixpkgs\"; # pin\n  };\n}";
        assert_eq!(
            decide_input(source, &[("v1.1", "2")]).unwrap(),
            Some((
                "inputs.hm.url".to_string(),
                "\"github:o/hm?ref=v1.1\"".to_string()
            ))
        );
    }

    #[test]
    fn a_parenthesized_flake_is_read() {
        let root =
            crate::parser::NixFile::parse(r#"(({ inputs.a.url = "github:o/a?ref=v1.0"; }))"#)
                .unwrap()
                .root_node();
        let names: Vec<String> = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .map(|input| input.unwrap().path)
            .collect();
        assert_eq!(names, ["inputs.a"]);
    }

    #[test]
    fn a_newer_tag_moves_the_ref_attribute_or_the_inline_ref() {
        let tags = [("v1.0", "1"), ("v1.1", "2")];
        assert_eq!(
            decide_input(
                r#"{ inputs.x = { type = "git"; url = "https://example.com/r"; ref = "v1.0"; }; }"#,
                &tags
            )
            .unwrap(),
            Some(("inputs.x.ref".to_string(), "\"refs/tags/v1.1\"".to_string()))
        );
        assert_eq!(
            decide_input(r#"{ inputs.x.url = "github:o/r?ref=v1.0&dir=d"; }"#, &tags).unwrap(),
            Some((
                "inputs.x.url".to_string(),
                "\"github:o/r?ref=v1.1&dir=d\"".to_string()
            ))
        );
    }

    #[test]
    fn a_tag_is_written_in_full_where_nix_would_read_a_branch() {
        let tags = [("v1.0", "1"), ("v1.1", "2")];
        let git = "git+https://example.com/r";
        for (url, new_url) in [
            (
                format!("{git}?ref=v1.0"),
                format!("{git}?ref=refs/tags/v1.1"),
            ),
            (
                format!("{git}?ref=refs/tags/v1.0"),
                format!("{git}?ref=refs/tags/v1.1"),
            ),
            (
                "github:o/r?ref=refs/tags/v1.0".to_string(),
                "github:o/r?ref=refs/tags/v1.1".to_string(),
            ),
        ] {
            for comment in ["", "# follow:regex v1.*"] {
                let source = format!("{{ inputs.x.url = \"{url}\"; {comment}\n }}");
                assert_eq!(
                    decide_input(&source, &tags).unwrap(),
                    Some(("inputs.x.url".to_string(), format!("\"{new_url}\""))),
                    "{source}"
                );
            }
        }
        let newest =
            format!("{{ inputs.x.url = \"{git}?ref=refs/tags/v1.1\"; # follow:regex v1.*\n }}");
        assert_eq!(decide_input(&newest, &tags).unwrap(), None);
    }

    #[test]
    fn pinned_branch_and_newest_inputs_are_left_alone() {
        for source in [
            r#"{ inputs.x = { # pin
                 type = "git"; url = "https://example.com/r"; ref = "v1.0"; }; }"#,
            r#"{ inputs.x.url = "github:o/r?ref=main"; }"#,
            r#"{ inputs.x.url = "github:o/r?ref=v1.1"; }"#,
        ] {
            assert_eq!(
                decide_input(source, &[("v1.1", "2")]).unwrap(),
                None,
                "{source}"
            );
        }
    }

    #[test]
    fn an_attribute_defined_twice_keeps_its_first_definition() {
        let tags = [("v1.0", "1"), ("v1.1", "2")];
        for source in [
            r#"{ inputs.x.type = "git"; inputs.x.url = "https://example.com/r"; inputs.x.ref = "v1.0"; inputs.x.ref = "main"; }"#,
            r#"{ inputs.x = { type = "git"; url = "https://example.com/r"; ref = "v1.0"; }; inputs.x.ref = "main"; }"#,
            r#"{ inputs.x.url = "github:o/r?ref=v1.0"; inputs.x.url = "github:o/r?ref=main"; }"#,
        ] {
            assert!(decide_input(source, &tags).unwrap().is_some(), "{source}");
        }
    }

    #[test]
    fn inputs_are_checked_in_source_order() {
        let source = r#"{
  inputs.e.url = "github:o/e?ref=v1.0";
  inputs = { c = { type = "git"; url = "https://example.com/c"; ref = "v1.0"; }; };
  inputs.a.url = "github:o/a?ref=v1.0";
  inputs.d = "github:o/d?ref=v1.0";
  inputs.b.type = "git";
  inputs.b.ref = "v1.0";
  inputs.b.url = "https://example.com/b";
}"#;
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let remote = FixedRemote::new(refs(&[("v1.0", "1"), ("v1.1", "2")]));
        let result = FlakeInputRule(InputSource::Flake).check(&root, &remote);
        assert!(result.problems.is_empty());
        let labels: Vec<String> = result
            .groups
            .iter()
            .flat_map(|group| {
                group
                    .updates
                    .iter()
                    .map(|update| update.field().to_string())
            })
            .collect();
        assert_eq!(
            labels,
            [
                "inputs.e.url",
                "inputs.c.ref",
                "inputs.a.url",
                "inputs.d.url",
                "inputs.b.ref"
            ]
        );
    }

    #[test]
    fn follow_writes_the_tag_it_picks_into_the_ref() {
        let tags = [("v1.0.0", "1"), ("v1.2.0", "2"), ("v2.0.0", "3")];
        for (source, field, value) in [
            (
                "{ inputs.x.url = \"github:o/r?ref=v1.0.0\"; # follow:semver ^1.0\n }",
                "inputs.x.url",
                "\"github:o/r?ref=v1.2.0\"",
            ),
            (
                "{ inputs.x = { # follow:regex v1\\..*\n type = \"git\"; url = \"https://example.com/r\"; ref = \"v1.0.0\"; }; }",
                "inputs.x.ref",
                "\"refs/tags/v1.2.0\"",
            ),
            (
                "{ inputs.x.url = \"github:o/r?ref=main\"; # follow:semver ^1.0\n }",
                "inputs.x.url",
                "\"github:o/r?ref=v1.2.0\"",
            ),
            (
                "{ inputs.x.url = \"github:o/r?dir=d\"; # follow:semver ^1.0\n }",
                "inputs.x.url",
                "\"github:o/r?ref=v1.2.0&dir=d\"",
            ),
            (
                "{ inputs.x.url = \"git+ssh://e.org/r?ref=v1.2.0\"; # follow:semver ^1.0\n }",
                "inputs.x.url",
                "\"git+ssh://e.org/r?ref=refs/tags/v1.2.0\"",
            ),
            (
                "{ flake-file.inputs.x = { ... }: { # follow:semver ^1.0\n url = \"github:o/r?ref=v1.0.0\"; }; }",
                "flake-file.inputs.x.url",
                "\"github:o/r?ref=v1.2.0\"",
            ),
        ] {
            assert_eq!(
                decide_input(source, &tags).unwrap(),
                Some((field.to_string(), value.to_string())),
                "{source}"
            );
        }
    }

    #[test]
    fn follow_branch_writes_the_name_of_the_branch() {
        for (written, new) in [
            ("?ref=v1.0", Some("?ref=v1.1")),
            ("?ref=refs/tags/v1.0", Some("?ref=refs/heads/v1.1")),
            ("", Some("?ref=v1.1")),
            ("?ref=v1.1", None),
            ("?ref=refs/heads/v1.1", None),
        ] {
            let source = format!(
                "{{ inputs.x.url = \"git+ssh://e.org/r{written}\"; # follow:branch v1.1\n }}"
            );
            let root = crate::parser::NixFile::parse(&source).unwrap().root_node();
            let input = collect_inputs(&InputSource::Flake, &root)
                .remove(0)
                .unwrap();
            let refs = Refs::new(vec![GitRef {
                kind: RefKind::Branch,
                name: "v1.1".to_string(),
                sha: "1".to_string(),
            }]);
            assert_eq!(
                decide(&input, &refs, "url")
                    .unwrap()
                    .map(|update| update.replacement().to_string()),
                new.map(|new| format!("\"git+ssh://e.org/r{new}\"")),
                "{source}"
            );
        }
    }

    #[test]
    fn a_ref_attribute_needs_a_type() {
        let source = r#"{ inputs.x = { url = "github:o/r"; ref = "v1.0"; }; }"#;
        assert!(matches!(
            decide_input(source, &[("v1.1", "2")]),
            Err(Problem::FlakeRefWithoutType { input }) if input == "inputs.x"
        ));
    }

    #[test]
    fn a_forge_input_written_as_attributes_moves_its_ref() {
        for (attrs, listed, new_ref) in [
            (
                r#"type = "github"; owner = "o"; repo = "r"; ref = "v1.0";"#,
                "https://github.com/o/r",
                "v1.1",
            ),
            (
                r#"type = "github"; owner = "o"; repo = "r"; ref = "refs/tags/v1.0";"#,
                "https://github.com/o/r",
                "refs/tags/v1.1",
            ),
            (
                r#"type = "gitlab"; owner = "g%2Fsub"; repo = "r"; host = "gitlab.gnome.org"; ref = "v1.0";"#,
                "https://gitlab.gnome.org/g/sub/r",
                "v1.1",
            ),
            (
                r#"type = "sourcehut"; owner = "~u"; repo = "r"; ref = "v1.0"; flake = false;"#,
                "https://git.sr.ht/~u/r",
                "v1.1",
            ),
        ] {
            let source = format!("{{ inputs.x = {{ {attrs} }}; }}");
            let root = crate::parser::NixFile::parse(&source).unwrap().root_node();
            let input = collect_inputs(&InputSource::Flake, &root)
                .remove(0)
                .unwrap();
            assert_eq!(input.flake_url.remote_url(), listed, "{source}");
            assert_eq!(
                decide_input(&source, &[("v1.0", "1"), ("v1.1", "2")]).unwrap(),
                Some(("inputs.x.ref".to_string(), format!("\"{new_ref}\""))),
                "{source}"
            );
        }
    }

    #[test]
    fn comments_mean_the_same_on_a_forge_input_written_as_attributes() {
        let tags = [("v1.0.0", "1"), ("v1.2.0", "2"), ("v2.0.0", "3")];
        for (comment, new_ref) in [
            ("# pin", None),
            ("# follow:semver ^1.0", Some("v1.2.0")),
            ("# follow:regex v2.*", Some("v2.0.0")),
        ] {
            let source = format!(
                "{{ inputs.x = {{ {comment}\n type = \"github\"; owner = \"o\"; repo = \"r\"; ref = \"v1.0.0\"; }}; }}"
            );
            assert_eq!(
                decide_input(&source, &tags).unwrap(),
                new_ref.map(|new| ("inputs.x.ref".to_string(), format!("\"{new}\""))),
                "{source}"
            );
        }
    }

    #[test]
    fn a_forge_input_that_cannot_move_is_left_alone_unless_it_follows() {
        for attrs in [
            r#"owner = "o"; repo = "r";"#,
            r#"owner = o; repo = "r"; ref = "v1.0.0";"#,
            r#"owner = "o"; repo = "r"; ref = "v1.0.0"; host = h;"#,
            r#"owner = "o"; repo = "r"; rev = "1111";"#,
        ] {
            let source = format!("{{ inputs.x = {{ type = \"github\"; {attrs} }}; }}");
            assert_eq!(
                input_paths(&InputSource::Flake, &source),
                Vec::<String>::new(),
                "{source}"
            );
            let source = format!(
                "{{ inputs.x = {{ # follow:semver ^1.0\n type = \"github\"; {attrs} }}; }}"
            );
            assert!(
                matches!(
                    decide_input(&source, &[("v1.2.0", "2")]),
                    Err(Problem::FollowUnsupported { .. })
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn an_input_at_a_rev_does_not_move() {
        let url = "git+https://example.com/r?ref=refs/tags/v1.0.0&rev=1111";
        let source = format!("{{ inputs.x.url = \"{url}\"; }}");
        assert_eq!(
            input_paths(&InputSource::Flake, &source),
            Vec::<String>::new()
        );
        let source = format!("{{ inputs.x.url = \"{url}\"; # follow:semver ^1.0\n }}");
        assert!(matches!(
            decide_input(&source, &[("v1.2.0", "2")]),
            Err(Problem::FollowUnsupported { .. })
        ));
    }

    #[test]
    fn a_comment_on_any_attribute_of_an_input_is_about_it() {
        for attr in [
            r#"inputs.nixpkgs.follows = "nixpkgs"; # pin"#,
            "# pin\n inputs.nixpkgs.follows = \"nixpkgs\";",
            r#"inputs = { nixpkgs.follows = "nixpkgs"; }; # pin"#,
            "inherit (x) flake; # pin",
            r#""${x}" = 1; # pin"#,
            "flake = false; # pin",
        ] {
            let source =
                format!("{{ inputs.x = {{ url = \"github:o/r?ref=v1.0\";\n {attr}\n }}; }}");
            assert_eq!(
                decide_input(&source, &[("v1.1", "2")]).unwrap(),
                None,
                "{source}"
            );
        }
        let flat = r#"{ inputs.x.url = "github:o/r?ref=v1.0";
            inputs.x.inputs.nixpkgs.follows = "nixpkgs"; # pin
        }"#;
        assert_eq!(decide_input(flat, &[("v1.1", "2")]).unwrap(), None);
    }

    #[test]
    fn a_comment_above_an_input_is_about_that_input_only() {
        let source = r#"{ inputs = {
            # pin
            a.url = "github:o/a?ref=v1.0";
            b.url = "github:o/b?ref=v1.0";
            # pin
            d = { url = "github:o/d?ref=v1.0"; };
        }; }"#;
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let moving: Vec<_> = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .map(Result::unwrap)
            .filter(is_tracked)
            .map(|input| input.path)
            .collect();
        assert_eq!(moving, ["inputs.b"]);
    }

    #[test]
    fn a_pin_wins_over_a_follow_on_an_input() {
        let source = r#"{ inputs.x = { # pin
            url = "github:o/r?ref=v1.0.0"; # follow:semver ^1.0
            }; }"#;
        assert_eq!(decide_input(source, &[("v1.2.0", "2")]).unwrap(), None);
    }

    #[test]
    fn a_follow_an_input_cannot_carry_out_is_a_problem() {
        type IsExpected = fn(&Problem) -> bool;
        let cases: [(&str, &str, IsExpected); 5] = [
            ("github:o/r?ref=v1.0.0", "branch dev", |problem| {
                matches!(problem, Problem::FollowNoMatch { .. })
            }),
            ("github:o/r?ref=v1.0.0", "semver ^3", |problem| {
                matches!(problem, Problem::FollowNoMatch { .. })
            }),
            ("github:o/r?ref=v1.0.0", "semver x y", |problem| {
                matches!(problem, Problem::InvalidFollowDirective { .. })
            }),
            ("github:o/r/v1.0.0", "semver ^1.0", |problem| {
                matches!(problem, Problem::FollowUnsupported { .. })
            }),
            ("path:./r", "semver ^1.0", |problem| {
                matches!(problem, Problem::FollowUnsupported { .. })
            }),
        ];
        for (url, directive, is_expected) in cases {
            let source = format!("{{ inputs.x.url = \"{url}\"; # follow:{directive}\n }}");
            let problem = decide_input(&source, &[("v1.2.0", "2")]).unwrap_err();
            assert!(is_expected(&problem), "{source}: {problem}");
        }
    }

    /// The paths of the inputs `from` declares in `source`.
    fn input_paths(from: &InputSource, source: &str) -> Vec<String> {
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        collect_inputs(from, &root)
            .into_iter()
            .map(|input| input.unwrap().path)
            .collect()
    }

    #[test]
    fn a_module_sets_flake_file_inputs() {
        for (source, path) in [
            (
                r#"{ flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }"#,
                "flake-file.inputs.x",
            ),
            (
                r#"{ flake-file.inputs.x = { ... }: {
                     url = "github:o/x?ref=v1.0"; inputs.nixpkgs.follows = "nixpkgs"; }; }"#,
                "flake-file.inputs.x",
            ),
            (
                r#"{ inputs, lib, ... }: { flake-file.inputs = { x = {
                     type = "git"; url = "https://example.com/x"; ref = "v1.0"; }; }; }"#,
                "flake-file.inputs.x",
            ),
            (
                r#"{ lib, ... }: let y = 1; in with lib; {
                     flake-file = { description = "d"; inputs.x.url = "github:o/x?ref=v1.0"; }; }"#,
                "flake-file.inputs.x",
            ),
            (
                r#"{ config = { flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }; }"#,
                "config.flake-file.inputs.x",
            ),
        ] {
            assert_eq!(
                input_paths(&InputSource::FlakeFileModule, source),
                [path],
                "{source}"
            );
        }
    }

    #[test]
    fn a_wrapped_definition_is_edited_inside_its_wrapper() {
        for source in [
            r#"{ flake-file.inputs.x.url = lib.mkDefault "github:o/x?ref=v1.0"; }"#,
            r#"{ flake-file.inputs.x.url = mkForce ("github:o/x?ref=v1.0"); }"#,
            r#"{ flake-file.inputs.x.url = lib.mkOverride 900 "github:o/x?ref=v1.0"; }"#,
            r#"{ flake-file.inputs.x = lib.mkDefault { url = "github:o/x?ref=v1.0"; }; }"#,
            r#"{ flake-file.inputs.x = { ... }: { url = lib.mkDefault "github:o/x?ref=v1.0"; }; }"#,
            r#"{ flake-file.inputs = lib.mkIf c { x.url = lib.mkDefault "github:o/x?ref=v1.0"; }; }"#,
            r#"{ config = lib.mkIf c (lib.mkForce { flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }); }"#,
        ] {
            let root = crate::parser::NixFile::parse(source).unwrap().root_node();
            let remote = FixedRemote::new(refs(&[("v1.0", "1"), ("v1.1", "2")]));
            let result = FlakeInputRule(InputSource::FlakeFileModule).check(&root, &remote);
            assert!(result.problems.is_empty(), "{source}");
            let updates: Vec<Update> = result
                .groups
                .into_iter()
                .flat_map(|group| group.updates)
                .collect();
            assert_eq!(
                crate::patch::apply_updates(source, &updates).unwrap(),
                source.replace("v1.0", "v1.1")
            );
        }
    }

    #[test]
    fn a_call_that_is_no_definition_wrapper_is_not_read() {
        for value in [
            r#"f "github:o/x?ref=v1.0""#,
            r#"lib.mkIf "github:o/x?ref=v1.0""#,
            r#"lib.mkDefault f "github:o/x?ref=v1.0""#,
        ] {
            let source = format!("{{ flake-file.inputs.x.url = {value}; }}");
            assert_eq!(
                input_paths(&InputSource::FlakeFileModule, &source),
                Vec::<String>::new(),
                "{source}"
            );
        }
    }

    #[test]
    fn only_the_flake_file_option_of_a_module_holds_inputs() {
        for source in [
            r#"{ ... }: { other.inputs.x.url = "github:o/x?ref=v1.0"; }"#,
            r#"{ ... }: { inputs.x.url = "github:o/x?ref=v1.0"; }"#,
            r#"{ ... }: { services.flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }"#,
            r#"{ ... }: { flake-file.tack.x.url = "github:o/x?ref=v1.0"; }"#,
            r#"{ ... }: { ${name}.inputs.x.url = "github:o/x?ref=v1.0"; }"#,
            // The input named flake-file overriding one of its own inputs.
            r#"{ inputs.flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }"#,
            r#"{ inputs = { flake-file.inputs.x.url = "github:o/x?ref=v1.0"; }; }"#,
        ] {
            assert_eq!(
                input_paths(&InputSource::FlakeFileModule, source),
                Vec::<String>::new(),
                "{source}"
            );
        }
    }

    #[test]
    fn a_generated_flake_has_no_inputs_of_its_own() {
        let flake = r#"{ inputs.x.url = "github:o/x?ref=v1.0"; }"#;
        for header in [
            "# DO-NOT-EDIT. This file was auto-generated using github:denful/flake-file.",
            "# Generated by a script.\n# Do not edit!",
            "/* Code generated by gen; DO NOT EDIT. */",
        ] {
            let source = format!("{header}\n{flake}");
            assert_eq!(
                input_paths(&InputSource::Flake, &source),
                Vec::<String>::new(),
                "{source}"
            );
        }
        for source in [
            format!("# Uses github:denful/flake-file.\n{flake}"),
            r#"{ # do not edit
                inputs.x.url = "github:o/x?ref=v1.0"; }"#
                .to_string(),
        ] {
            assert_eq!(
                input_paths(&InputSource::Flake, &source),
                ["inputs.x"],
                "{source}"
            );
        }
    }

    #[test]
    fn a_pin_after_a_one_line_input_pins_only_that_input() {
        let source = "{ inputs.x.url = \"github:o/x?ref=v1.0\"; # pin\n\
                      inputs.y.url = \"github:o/y?ref=v1.0\";\n\
                      inputs.z = { type = \"git\"; url = \"https://example.com/z\"; ref = \"v1.0\"; }; # pin\n }";
        let root = crate::parser::NixFile::parse(source).unwrap().root_node();
        let moving: Vec<_> = collect_inputs(&InputSource::Flake, &root)
            .into_iter()
            .map(|input| input.unwrap_or_else(|problem| panic!("{problem}")))
            .filter(is_tracked)
            .map(|input| input.path)
            .collect();
        assert_eq!(moving, ["inputs.y"]);
    }

    #[test]
    fn a_pin_on_a_flake_file_input_pins_it() {
        for source in [
            "{ flake-file.inputs.x = { ... }: { # pin\n url = \"github:o/x?ref=v1.0\"; }; }",
            "{ flake-file.inputs.x.url = lib.mkDefault # pin\n \"github:o/x?ref=v1.0\"; }",
            "{ flake-file.inputs.x.url = lib.mkIf c (lib.mkDefault # pin\n \"github:o/x?ref=v1.0\"); }",
            "{ flake-file.inputs.x = { ... }: # pin\n { url = \"github:o/x?ref=v1.0\"; }; }",
        ] {
            assert_eq!(
                decide_input(source, &[("v1.1", "2")]).unwrap(),
                None,
                "{source}"
            );
        }
    }
}

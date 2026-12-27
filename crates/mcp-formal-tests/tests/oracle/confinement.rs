//! CONF-001 to CONF-004: the walk, the write open and the caller pre-checks on real trees.
//!
//! The model tree is read back from the disk and contains the real ancestors of the temporary
//! directory, so `..` and absolute link targets resolve alike on both sides.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, symlink};
use std::path::{Component, Path, PathBuf};

use mcp_execution_core::{
    ConfinementError, ConfinementTarget, ServerSlug, open_confined_write, resolve_confined_path,
};
use mcp_execution_server::relative_subpath;
use mcp_execution_skill::scripts::{Overwrite, RecipeName, save};
use mcp_execution_skill::{OutputPathError, resolve_skill_output_path};
use nix::errno::Errno;
use nix::sys::stat::Mode;
use proptest::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::{Oracle, check, hex, unhex};

/// Hop bound given to the model. macOS and Linux give up at different depths between 30 and 45,
/// so a case that needs a number in that range is discarded.
const HOPS: u64 = 40;
const AMBIGUOUS_HOPS: std::ops::RangeInclusive<u64> = 30..=45;

const BASE: &str = "base";
const OUTSIDE: &str = "out";
/// Empty directories between the temporary directory and the top, so that a `..` above the top
/// stays where the model knows every entry.
const PADDING: &str = "w/w/w/w/w/w/w/w";

#[derive(Debug, Clone, Copy)]
enum Root {
    Top,
    Base,
    Outside,
}

impl Root {
    fn join(self, top: &Path) -> PathBuf {
        match self {
            Self::Top => top.to_path_buf(),
            Self::Base => top.join(BASE),
            Self::Outside => top.join(OUTSIDE),
        }
    }
}

/// A path text, relative or below one of the roots.
#[derive(Debug, Clone)]
struct Text {
    root: Option<Root>,
    rest: String,
}

impl Text {
    fn relative(rest: &str) -> Self {
        Self {
            root: None,
            rest: rest.to_owned(),
        }
    }

    fn below(root: Root, rest: &str) -> Self {
        Self {
            root: Some(root),
            rest: rest.to_owned(),
        }
    }

    fn render(&self, top: &Path) -> String {
        self.root.map_or_else(
            || self.rest.clone(),
            |root| format!("{}/{}", root.join(top).display(), self.rest),
        )
    }
}

#[derive(Debug, Clone)]
enum Kind {
    Dir,
    File,
    Special,
    Link(Text),
}

#[derive(Debug, Clone)]
struct Entry {
    root: Root,
    path: Vec<&'static str>,
    kind: Kind,
}

fn entry(root: Root, path: &[&'static str], kind: Kind) -> Entry {
    Entry {
        root,
        path: path.to_vec(),
        kind,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    Dir,
    File,
    Special,
    Link(Vec<u8>),
}

/// The temporary tree: `base` (the trusted base) and `out` (outside it).
struct World {
    _dir: TempDir,
    top: PathBuf,
}

impl World {
    fn new(entries: &[Entry]) -> Self {
        let dir = TempDir::new().expect("temp dir");
        let top = dir
            .path()
            .canonicalize()
            .expect("canonical temp dir")
            .join(PADDING);
        std::fs::create_dir_all(&top).expect("padding");
        std::fs::create_dir(top.join(BASE)).expect("base");
        std::fs::create_dir(top.join(OUTSIDE)).expect("out");
        for entry in entries {
            Self::add(&top, entry);
        }
        Self { _dir: dir, top }
    }

    /// Adds `entry` unless an earlier one is in the way.
    fn add(top: &Path, entry: &Entry) {
        let (last, parents) = entry.path.split_last().expect("non-empty path");
        let mut path = entry.root.join(top);
        for parent in parents {
            path.push(parent);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return,
                Err(_) => std::fs::create_dir(&path).expect("parent"),
            }
        }
        path.push(last);
        if std::fs::symlink_metadata(&path).is_ok() {
            return;
        }
        match &entry.kind {
            Kind::Dir => std::fs::create_dir(&path).expect("dir"),
            Kind::File => std::fs::write(&path, b"").expect("file"),
            Kind::Special => nix::unistd::mkfifo(&path, Mode::S_IRWXU).expect("fifo"),
            Kind::Link(target) => symlink(target.render(top), &path).expect("link"),
        }
    }

    /// The names from `/` to the top of the tree.
    fn top_names(&self) -> Vec<Vec<u8>> {
        names_of(&self.top)
    }

    /// Everything below the top, keyed by the names from the top, without following links.
    fn snapshot(&self) -> BTreeMap<Vec<Vec<u8>>, Found> {
        fn visit(dir: &Path, at: &[Vec<u8>], into: &mut BTreeMap<Vec<Vec<u8>>, Found>) {
            for child in std::fs::read_dir(dir).expect("read dir") {
                let child = child.expect("dir entry");
                let mut names = at.to_vec();
                names.push(child.file_name().as_bytes().to_vec());
                let kind = child.file_type().expect("file type");
                let found = if kind.is_dir() {
                    visit(&child.path(), &names, into);
                    Found::Dir
                } else if kind.is_symlink() {
                    let target = std::fs::read_link(child.path()).expect("read link");
                    Found::Link(target.as_os_str().as_bytes().to_vec())
                } else if kind.is_fifo() {
                    Found::Special
                } else {
                    Found::File
                };
                into.insert(names, found);
            }
        }
        let mut found = BTreeMap::new();
        visit(&self.top, &[], &mut found);
        found
    }

    /// Whether a link of the tree is one macOS `realpath` accepts and the kernel refuses.
    #[cfg(target_os = "macos")]
    fn has_lenient_realpath_link(&self) -> bool {
        self.snapshot().iter().any(|(names, found)| {
            let mut path = self.top.clone();
            path.extend(names.iter().map(|name| OsStr::from_bytes(name)));
            matches!(found, Found::Link(_))
                && std::fs::canonicalize(&path).is_ok()
                && std::fs::metadata(&path)
                    .is_err_and(|error| error.raw_os_error() == Some(Errno::ENOTDIR as i32))
        })
    }

    /// The oracle's node list: `/`, the ancestors of the top, then the tree.
    fn nodes(&self) -> Vec<Value> {
        let top = self.top_names();
        let tree = self.snapshot();
        let mut index: BTreeMap<Vec<Vec<u8>>, usize> = BTreeMap::new();
        let mut kinds: Vec<(Vec<Vec<u8>>, Found)> = (0..=top.len())
            .map(|depth| (top[..depth].to_vec(), Found::Dir))
            .collect();
        kinds.extend(tree.into_iter().map(|(names, found)| {
            let mut full = top.clone();
            full.extend(names);
            (full, found)
        }));
        for (ino, (names, _)) in kinds.iter().enumerate() {
            index.insert(names.clone(), ino);
        }
        kinds
            .iter()
            .map(|(names, found)| match found {
                Found::Dir => {
                    let entries: Vec<Value> = index
                        .iter()
                        .filter(|(child, _)| {
                            child.len() == names.len() + 1 && child.starts_with(names)
                        })
                        .map(|(child, ino)| json!([hex(&child[names.len()]), ino]))
                        .collect();
                    json!(["dir", entries])
                }
                Found::File => json!(["file"]),
                Found::Special => json!(["special"]),
                Found::Link(target) => json!(["link", hex(target)]),
            })
            .collect()
    }
}

/// The names of a path, `..` kept and `/` and `.` dropped.
fn names_of(path: &Path) -> Vec<Vec<u8>> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.as_bytes().to_vec()),
            Component::ParentDir => Some(b"..".to_vec()),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

fn hex_names(names: &[Vec<u8>]) -> Value {
    Value::from(names.iter().map(hex).collect::<Vec<_>>())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
}

fn refusal(error: &ConfinementError) -> &'static str {
    match error {
        ConfinementError::InvalidSegment { .. } => "invalid_segment",
        ConfinementError::SegmentIsSymlink { .. } => "segment_is_symlink",
        ConfinementError::Escape { .. } => "escape",
        ConfinementError::NotADirectory { .. } => "not_a_directory",
        ConfinementError::WrongTargetKind { .. } => "wrong_target_kind",
        ConfinementError::CreateDir { .. } => "create_dir",
        ConfinementError::Io(_) => "io",
        other => panic!("unknown refusal: {other}"),
    }
}

#[derive(Debug, Clone)]
struct Resolve {
    entries: Vec<Entry>,
    segment: String,
    rel: String,
    target: Option<(bool, Text)>,
}

/// Compares one walk; `false` when the case is discarded for its hop count.
fn resolve_agrees(
    oracle: &Oracle,
    runtime: &tokio::runtime::Runtime,
    case: &Resolve,
) -> Result<bool, TestCaseError> {
    let world = World::new(&case.entries);
    let top = world.top_names();
    let mut base = top.clone();
    base.push(BASE.into());
    let target = case
        .target
        .as_ref()
        .map(|(is_file, text)| (*is_file, text.render(&world.top)));
    let input = json!({
        "nodes": world.nodes(),
        "base": hex_names(&base),
        "segment": hex(&case.segment),
        "rel": hex(&case.rel),
        "target": target
            .as_ref()
            .map(|(is_file, name)| json!([if *is_file { "file" } else { "dir" }, hex(name)])),
        "hops": HOPS,
    });
    let model = oracle.call("resolve", &input);
    if AMBIGUOUS_HOPS.contains(&model["hops_used"].as_u64().expect("hops_used")) {
        return Ok(false);
    }

    // Stated limit, `specs/formal/spec.md` section 4.
    #[cfg(target_os = "macos")]
    if model["result"] == json!(["err", "io"]) && world.has_lenient_realpath_link() {
        return Ok(true);
    }

    let before = world.snapshot();
    let code = runtime.block_on(resolve_confined_path(
        &world.top.join(BASE),
        &case.segment,
        Path::new(&case.rel),
        target.as_ref().map(|(is_file, name)| {
            if *is_file {
                ConfinementTarget::File(OsStr::new(name))
            } else {
                ConfinementTarget::Directory(OsStr::new(name))
            }
        }),
    ));
    let after = world.snapshot();

    let code_result = match &code {
        Ok(path) => json!(["ok", hex_names(&names_of(path))]),
        Err(error) => json!(["err", refusal(error)]),
    };
    let mut code_created: Vec<Value> = after
        .iter()
        .filter(|(names, _)| !before.contains_key(*names))
        .map(|(names, found)| {
            assert_eq!(*found, Found::Dir, "the walk creates only directories");
            let mut full = top.clone();
            full.extend(names.iter().cloned());
            hex_names(&full)
        })
        .collect();
    let mut model_created = model["created"].as_array().expect("created").clone();
    code_created.sort_by_key(Value::to_string);
    model_created.sort_by_key(Value::to_string);

    prop_assert!(
        code_result == model["result"] && code_created == model_created,
        "resolve diverges\ncase: {case:?}\ninput: {input}\ncode: {code_result} created {code_created:?}\nmodel: {} created {model_created:?}\ncode error: {:?}",
        model["result"],
        code.err()
    );
    let kept = before
        .iter()
        .all(|(names, found)| after.get(names) == Some(found));
    prop_assert!(kept, "the walk changed an existing entry: {case:?}");
    Ok(true)
}

fn name() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["p", "q", "r", "s"])
}

fn joined(pieces: &'static [&'static str], length: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(pieces), 0..=length)
        .prop_map(|pieces| pieces.join("/"))
}

fn root() -> impl Strategy<Value = Root> {
    prop_oneof![5 => Just(Root::Base), 2 => Just(Root::Outside), 1 => Just(Root::Top)]
}

fn link_target() -> impl Strategy<Value = Text> {
    let rest = || {
        (
            prop::collection::vec(
                prop::sample::select(vec!["p", "q", "r", "s", "s", ".", "..", ".."]),
                1..4,
            ),
            prop::bool::weighted(0.1),
        )
            .prop_map(|(pieces, slash)| {
                let mut rest = pieces.join("/");
                if slash {
                    rest.push('/');
                }
                rest
            })
    };
    prop_oneof![
        3 => rest().prop_map(|rest| Text::relative(&rest)),
        2 => (root(), rest()).prop_map(|(root, rest)| Text::below(root, &rest)),
    ]
    // A stated limit of the model: `specs/formal/spec.md` section 4.
    .prop_filter("target ending in /.", |text| {
        !(text.rest.ends_with("/.") || text.rest == "." && text.root.is_some())
    })
}

fn entries() -> impl Strategy<Value = Vec<Entry>> {
    let kind = prop_oneof![
        4 => Just(Kind::Dir),
        2 => Just(Kind::File),
        1 => Just(Kind::Special),
        5 => link_target().prop_map(Kind::Link),
    ];
    let location = prop_oneof![
        // Mostly below the usual segment.
        5 => prop::collection::vec(name(), 0..3).prop_map(|rest| {
            let mut path = vec!["s"];
            path.extend(rest);
            (Root::Base, path)
        }),
        2 => prop::collection::vec(name(), 1..3).prop_map(|path| (Root::Base, path)),
        2 => prop::collection::vec(name(), 1..3).prop_map(|path| (Root::Outside, path)),
    ];
    prop::collection::vec(
        (location, kind).prop_map(|((root, path), kind)| Entry { root, path, kind }),
        0..8,
    )
}

fn segment() -> impl Strategy<Value = String> {
    prop_oneof![
        12 => Just("s".to_owned()),
        2 => name().prop_map(str::to_owned),
        1 => prop::sample::select(vec!["", ".", "..", "s/p", "s/", "./s", "/s"])
            .prop_map(str::to_owned),
    ]
}

fn relative_dirs() -> impl Strategy<Value = String> {
    let pieces = joined(&["p", "q", "r", "s", "p", "q", ".", "..", ""], 4);
    (prop::bool::weighted(0.05), pieces).prop_map(|(absolute, pieces)| {
        if absolute {
            format!("/{pieces}")
        } else {
            pieces
        }
    })
}

fn target_name() -> impl Strategy<Value = Text> {
    prop_oneof![
        8 => name().prop_map(Text::relative),
        2 => joined(&["p", "q", "s", ".", "..", ""], 3).prop_map(|rest| Text::relative(&rest)),
        1 => (root(), joined(&["p", "q", "s"], 3))
            .prop_map(|(root, rest)| Text::below(root, &rest)),
    ]
}

fn resolve_case() -> impl Strategy<Value = Resolve> {
    (
        entries(),
        segment(),
        relative_dirs(),
        prop::option::weighted(0.75, (any::<bool>(), target_name())),
    )
        .prop_map(|(entries, segment, rel, target)| Resolve {
            entries,
            segment,
            rel,
            target,
        })
}

/// Fixed cases, kept forever; a divergence found later is added here.
fn resolve_regressions() -> Vec<Resolve> {
    let link = |path: &[&'static str], target: Text| entry(Root::Base, path, Kind::Link(target));
    let case = |entries: Vec<Entry>, rel: &str| Resolve {
        entries,
        segment: "s".to_owned(),
        rel: rel.to_owned(),
        target: Some((true, Text::relative("r"))),
    };
    vec![
        case(vec![link(&["s", "p"], Text::relative("p"))], "p/q"),
        case(vec![link(&["s", "p"], Text::relative("q/r"))], "p"),
        case(
            vec![
                entry(Root::Base, &["s", "q"], Kind::Dir),
                link(&["s", "p"], Text::relative("q")),
            ],
            "p/q",
        ),
        case(
            vec![
                entry(Root::Base, &["s", "q"], Kind::Dir),
                link(&["s", "p"], Text::below(Root::Base, "s/q")),
            ],
            "p",
        ),
        case(
            vec![link(&["s", "p"], Text::below(Root::Outside, ""))],
            "p/q",
        ),
        case(vec![link(&["s"], Text::below(Root::Outside, ""))], "p"),
        case(vec![entry(Root::Base, &["s", "p"], Kind::Dir)], "p/.."),
        case(Vec::new(), "p/.."),
        case(vec![entry(Root::Base, &["s", "r"], Kind::Special)], ""),
        // Model divergence: an empty file name is the directory itself for the code.
        Resolve {
            target: Some((true, Text::relative(""))),
            ..case(Vec::new(), "")
        },
        // Model divergence: the model looks `..` up as a file name in an existing directory target.
        Resolve {
            target: Some((false, Text::relative(".."))),
            ..case(Vec::new(), "q")
        },
        // Divergence on macOS: its `realpath` accepts `..` and a trailing `/` after a file.
        Resolve {
            target: None,
            ..case(
                vec![
                    entry(Root::Base, &["s", "s"], Kind::File),
                    link(&["s", "q"], Text::relative("s/..")),
                ],
                "q",
            )
        },
        Resolve {
            target: None,
            ..case(
                vec![
                    entry(Root::Base, &["r"], Kind::File),
                    link(&["s", "s"], Text::relative("../r/")),
                ],
                "s",
            )
        },
        // Model divergence: the model drops a trailing `/.` of a target name.
        Resolve {
            target: Some((false, Text::relative("p/."))),
            ..case(vec![entry(Root::Base, &["s", "p"], Kind::File)], "")
        },
    ]
}

#[test]
#[ignore = "needs the Lean oracle"]
fn resolve_agrees_with_the_model() {
    let oracle = Oracle::start();
    let runtime = runtime();
    for case in resolve_regressions() {
        let compared =
            resolve_agrees(&oracle, &runtime, &case).unwrap_or_else(|error| panic!("{error}"));
        assert!(compared, "a fixed case is never discarded: {case:?}");
    }
    let total = std::cell::Cell::new(0_u32);
    let discarded = std::cell::Cell::new(0_u32);
    check(&resolve_case(), |case| {
        total.set(total.get() + 1);
        if !resolve_agrees(&oracle, &runtime, &case)? {
            discarded.set(discarded.get() + 1);
        }
        Ok(())
    });
    assert!(
        discarded.get() <= total.get() / 100,
        "{} of {} cases discarded",
        discarded.get(),
        total.get()
    );
}

#[derive(Debug, Clone)]
struct OpenWrite {
    entries: Vec<Entry>,
    root: Root,
    path: Vec<&'static str>,
}

fn errno_name(error: &std::io::Error) -> String {
    let errno = Errno::from_raw(error.raw_os_error().expect("an OS error"));
    match errno {
        Errno::ENOENT => "noent",
        Errno::ENOTDIR => "notdir",
        Errno::EISDIR => "isdir",
        Errno::ELOOP => "loop",
        Errno::EEXIST => "exist",
        other => panic!("unexpected errno {other}"),
    }
    .to_owned()
}

fn open_write_agrees(oracle: &Oracle, case: &OpenWrite) -> Result<(), TestCaseError> {
    let world = World::new(&case.entries);
    let mut path = case.root.join(&world.top);
    path.extend(&case.path);
    let input = json!({
        "nodes": world.nodes(),
        "path": hex_names(&names_of(&path)),
        "hops": HOPS,
    });
    let model = oracle.call("open_write", &input);

    // A FIFO without a reader would block the open for writing.
    let _reader: Option<File> = std::fs::symlink_metadata(&path)
        .is_ok_and(|meta| meta.file_type().is_fifo())
        .then(|| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .expect("fifo reader")
        });
    let code = match open_confined_write(&path) {
        Ok(file) => {
            let parent = path
                .parent()
                .expect("parent")
                .canonicalize()
                .expect("canonical parent");
            let name = path.file_name().expect("name");
            let written = std::fs::symlink_metadata(parent.join(name)).expect("written entry");
            let opened = file.metadata().expect("opened file");
            prop_assert_eq!((written.dev(), written.ino()), (opened.dev(), opened.ino()));
            json!(["ok", hex_names(&names_of(&parent)), hex(name.as_bytes())])
        }
        Err(error) => json!(["err", errno_name(&error)]),
    };
    prop_assert_eq!(
        &code,
        &model,
        "open_write diverges\ncase: {:?}\ninput: {}",
        case,
        input
    );
    Ok(())
}

#[test]
#[ignore = "needs the Lean oracle"]
fn open_write_agrees_with_the_model() {
    let oracle = Oracle::start();
    let link = |target: Text| entry(Root::Base, &["p"], Kind::Link(target));
    for (entries, path) in [
        (vec![link(Text::below(Root::Outside, "q"))], vec!["p"]),
        (vec![link(Text::relative("q"))], vec!["p"]),
        (vec![link(Text::below(Root::Outside, ""))], vec!["p", "q"]),
        (vec![link(Text::relative("p"))], vec!["p", "q"]),
    ] {
        let case = OpenWrite {
            entries,
            root: Root::Base,
            path,
        };
        open_write_agrees(&oracle, &case).unwrap_or_else(|error| panic!("{error}"));
    }
    let cases = (
        entries(),
        root().prop_filter("below a root", |root| !matches!(root, Root::Top)),
        prop::collection::vec(name(), 1..4),
    )
        .prop_map(|(entries, root, path)| OpenWrite {
            entries,
            root,
            path,
        });
    check(&cases, |case| open_write_agrees(&oracle, &case));
}

/// A caller-supplied path built from pieces the pre-checks tell apart.
fn caller_path() -> impl Strategy<Value = String> {
    (
        prop::bool::weighted(0.15),
        joined(&["a", "b", "c", ".", "..", "~", "", "~x", "é", "..."], 4),
        prop::bool::weighted(0.15),
    )
        .prop_map(|(absolute, pieces, slash)| {
            let start = if absolute { "/" } else { "" };
            let end = if slash { "/" } else { "" };
            format!("{start}{pieces}{end}")
        })
}

fn output_refusal(error: &OutputPathError) -> &'static str {
    match error {
        OutputPathError::AbsolutePath { .. } => "absolute",
        OutputPathError::TildeComponent { .. } => "tilde",
        OutputPathError::ParentTraversal { .. } => "parent",
        OutputPathError::InvalidPath { .. } => "no_file_name",
        other => panic!("unexpected refusal: {other}"),
    }
}

#[test]
#[ignore = "needs the Lean oracle"]
fn relative_target_agrees() {
    let oracle = Oracle::start();
    let runtime = runtime();
    let server = ServerSlug::new("s").expect("slug");
    check(&caller_path(), |raw| {
        let base = TempDir::new().expect("temp dir");

        let code = match runtime.block_on(resolve_skill_output_path(
            base.path(),
            &server,
            Some(Path::new(&raw)),
        )) {
            Ok(path) => {
                let root = base.path().canonicalize().expect("canonical").join("s");
                let inside = path.strip_prefix(&root).expect("below the segment");
                let mut names = names_of(inside);
                let name = names.pop().expect("file name");
                json!(["ok", hex_names(&names), hex(name)])
            }
            Err(error) => json!(["err", output_refusal(&error)]),
        };

        let model = oracle.call("relative_target", &json!(hex(&raw)));
        prop_assert_eq!(code, model, "relative_target {:?}", raw);
        Ok(())
    });
}

#[test]
#[ignore = "needs the Lean oracle"]
fn relative_subpath_agrees() {
    let oracle = Oracle::start();
    check(&caller_path(), |raw| {
        let code = match relative_subpath(Some(Path::new(&raw))) {
            Ok(path) => json!(["ok", hex(path.as_os_str().as_bytes())]),
            Err(error) => {
                let message = error.to_string();
                let class = if message.contains("absolute") {
                    "absolute"
                } else {
                    assert!(message.contains(".."), "unexpected refusal: {message}");
                    "parent"
                };
                json!(["err", class])
            }
        };

        let model = oracle.call("relative_subpath", &json!(hex(&raw)));
        prop_assert_eq!(code, model, "relative_subpath {:?}", raw);
        Ok(())
    });
}

fn script_name() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-z0-9-]{0,8}",
        2 => "(con|prn|aux|nul|com[0-9]|lpt[0-9]|com|CON|Nul)",
        1 => "[a-z]{62,66}",
        1 => "\\PC{0,6}",
    ]
}

/// The name of the file `save` writes for a valid script name.
fn saved_file_name(runtime: &tokio::runtime::Runtime, name: &RecipeName) -> Vec<u8> {
    let base = TempDir::new().expect("temp dir");
    let skill = base.path().join("skill");
    std::fs::create_dir(&skill).expect("skill dir");
    let header = json!({
        "v": 1,
        "name": name.as_str(),
        "description": "d",
        "parameters": [],
        "tools": [],
        "writes": "read_only",
    });
    let text = format!("/*! mcp-script\n{header}\n*/\nexport {{}};\n");
    let path = runtime
        .block_on(save(&skill, name, &text, Overwrite::Refuse))
        .expect("save");
    path.file_name().expect("file name").as_bytes().to_vec()
}

#[test]
#[ignore = "needs the Lean oracle"]
fn script_file_name_agrees() {
    let oracle = Oracle::start();
    let runtime = runtime();
    check(&script_name(), |raw| {
        let code = RecipeName::new(&raw).map_or_else(
            |_| json!(["err", "invalid_name"]),
            |name| json!(["ok", hex(saved_file_name(&runtime, &name))]),
        );

        let model = oracle.call("script_file_name", &json!(hex(&raw)));
        prop_assert_eq!(&code, &model, "script_file_name {:?}", raw);
        if model[0] == "ok" {
            prop_assert!(unhex(&model[1]).ends_with(b".ts"));
        }
        Ok(())
    });
}

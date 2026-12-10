//! Regression suite and public product hygiene gate.

#[path = "support/hygiene.rs"]
mod hygiene;
mod support;

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use hygiene::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use support::{TempDir, repository};

fn scan(path: &str, data: impl AsRef<[u8]>) -> Vec<String> {
    scan_text(path, data.as_ref(), &BTreeSet::new(), false)
}

#[test]
fn public_hygiene_gate() {
    let root = repository();
    let ref_name = std::env::var("ZION_HYGIENE_REF").ok();
    let entries = if let Some(reference) = ref_name {
        ref_entries(&root, &reference)
    } else {
        worktree_entries(&root)
    }
    .expect("inspect candidate tree");
    let allowlist = Allowlist::load(&root.join(ALLOWLIST)).expect("validate reviewed allowlist");
    let mut problems = check(&entries, &allowlist);
    for entry in &entries {
        if !allowed_source_language(&entry.path) {
            problems.push(format!("{}: non-Rust source outside Vasco DSL", entry.path));
        }
    }
    for problem in problems.iter().take(80) {
        eprintln!("{}", safe_diagnostic(problem));
    }
    assert!(
        problems.is_empty(),
        "Public hygiene FAILED: {} findings in {} inspected paths",
        problems.len(),
        entries.len()
    );
    println!(
        "Public hygiene passed: {} paths, including inspected synthetic archive and fixture pins",
        entries.len()
    );
}

#[test]
fn denied_names_and_paths_are_case_insensitive() {
    for marker in INTERNAL_IDENTIFIERS.iter().chain(INTERNAL_PATHS) {
        assert!(
            scan(
                "example.txt",
                format!("prefix{}suffix", marker.to_uppercase())
            )
            .iter()
            .any(|r| r.contains("private identifier/path"))
        );
    }
    assert!(
        scan(
            "example.md",
            "Historical .matrix/, MATRIX_SESSION_BINDING, X-Matrix-Binding, matrix://"
        )
        .is_empty()
    );
}

#[test]
fn public_urls_are_exact_and_path_specific() {
    let data = format!("git clone {ZION_REPO_URL}\n");
    assert!(scan("README.md", &data).is_empty());
    assert!(!scan("other.md", &data).is_empty());
    assert!(!scan("README.md", format!("{}-private", data.trim())).is_empty());
    assert!(
        !scan(
            "README.md",
            format!("{data}{}", INTERNAL_IDENTIFIERS[0].to_uppercase())
        )
        .is_empty()
    );
    let dep = format!("source = \"git+{BLITZ_REPO_URL}?rev=example\"");
    assert!(scan("Cargo.lock", &dep).is_empty());
    assert!(!scan("docs/example.md", &dep).is_empty());
    assert!(
        !scan(
            CHECKER,
            format!("PRIVATE = \"{}\"", INTERNAL_IDENTIFIERS[0])
        )
        .is_empty()
    );
    assert!(scan(CHECKER, format!("    \"{}\",", INTERNAL_IDENTIFIERS[0])).is_empty());
}

#[test]
fn copyright_allowance_is_exact_and_path_specific() {
    assert!(scan("LICENSE", COPYRIGHT_LINE).is_empty());
    assert!(!scan("README.md", COPYRIGHT_LINE).is_empty());
    assert!(!scan("LICENSE", format!("{COPYRIGHT_LINE} extra")).is_empty());
    assert!(
        !scan(
            "LICENSE",
            format!("{COPYRIGHT_LINE}\n{}", INTERNAL_IDENTIFIERS[0])
        )
        .is_empty()
    );
}

#[test]
fn vasco_pin_and_reviewed_lock_allowances_are_narrow() {
    assert!(scan("flake.nix", VASCO_FLAKE_URL).is_empty());
    assert!(!scan("specs/example.md", VASCO_FLAKE_URL).is_empty());
    assert!(!scan("flake.nix", format!("{VASCO_FLAKE_URL}-private")).is_empty());
    let rules = BTreeSet::new();
    assert!(scan_text("flake.lock", VASCO_LOCK_OWNER_LINE.as_bytes(), &rules, true).is_empty());
    assert!(!scan("flake.lock", VASCO_LOCK_OWNER_LINE).is_empty());
    assert!(
        !scan_text(
            "specs/example.md",
            VASCO_LOCK_OWNER_LINE.as_bytes(),
            &rules,
            true
        )
        .is_empty()
    );
    assert!(
        !scan_text(
            "flake.lock",
            format!("{VASCO_LOCK_OWNER_LINE} extra").as_bytes(),
            &rules,
            true
        )
        .is_empty()
    );
}

#[test]
fn hex_literals_require_exact_value_and_path() {
    let token32 = "a".repeat(32);
    let token64 = "B".repeat(64);
    let allowlist = Allowlist {
        literals: BTreeMap::from([("example.rs".into(), BTreeSet::from([token32.clone()]))]),
        ..Allowlist::default()
    };
    assert!(scan_entry(&Entry::file("example.rs", &token32), &allowlist).is_empty());
    for entry in [
        Entry::file("example.rs", format!("{token32}a")),
        Entry::file("example.rs", format!("{token32}\n{token64}")),
        Entry::file("different.rs", &token32),
        Entry::file(&format!("{token64}.md"), "example"),
    ] {
        let problems = scan_entry(&entry, &allowlist);
        assert!(!problems.is_empty());
        assert!(
            !problems
                .iter()
                .map(|p| safe_diagnostic(p))
                .collect::<Vec<_>>()
                .join("\n")
                .contains(&token64)
        );
    }
}

#[test]
fn review_pin_fails_closed_on_changed_bytes_and_still_scans_names() {
    let path = "Cargo.lock";
    let data = format!("checksum: {}", "1".repeat(64));
    let allowlist = Allowlist {
        reviewed: BTreeMap::from([(path.into(), checksum(data.as_bytes()))]),
        ..Allowlist::default()
    };
    assert!(scan_entry(&Entry::file(path, &data), &allowlist).is_empty());
    let modified = format!("{data}\n{}", "2".repeat(64));
    let problems = scan_entry(&Entry::file(path, &modified), &allowlist);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("reviewed dependency/fixture bytes changed"))
    );
    assert!(
        problems
            .iter()
            .any(|p| p.contains("unreviewed long hexadecimal"))
    );
    let denied = format!("{data}\n{}", INTERNAL_IDENTIFIERS.last().unwrap());
    let allowlist = Allowlist {
        reviewed: BTreeMap::from([(path.into(), checksum(denied.as_bytes()))]),
        ..Allowlist::default()
    };
    assert!(!scan_entry(&Entry::file(path, denied), &allowlist).is_empty());
}

#[test]
fn binary_private_paths_and_symlinks_fail_closed() {
    let allowlist = Allowlist::default();
    let symlink = |path: &str, data: &str| Entry {
        path: path.into(),
        data: data.as_bytes().into(),
        kind: Kind::Symlink,
    };
    assert!(scan_entry(&symlink("CLAUDE.md", "AGENTS.md"), &allowlist).is_empty());
    for entry in [
        Entry::file("binary.dat", b"\0private"),
        Entry::file(".zion/config.json", "{}"),
        Entry::file("path/.matrix/config.json", "{}"),
        Entry::file("memories/example.md", "example"),
        Entry::file("path/access.json", "{}"),
        symlink("other.md", "/tmp/example"),
    ] {
        assert!(!scan_entry(&entry, &allowlist).is_empty(), "{}", entry.path);
    }
}

fn mutate_base(
    name: &str,
    mut modify: impl FnMut(&mut tar::Header, &mut Vec<u8>),
    link: bool,
) -> Entry {
    let raw = fs::read(repository().join(ARCHIVE)).unwrap();
    let mut source = tar::Archive::new(GzDecoder::new(raw.as_slice()));
    let mut target = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    for item in source.entries().unwrap() {
        let mut item = item.unwrap();
        let mut header = item.header().clone();
        let path = item.path().unwrap().to_path_buf();
        let mut data = vec![];
        item.read_to_end(&mut data).unwrap();
        if path.to_str().unwrap().trim_end_matches('/') == name {
            modify(&mut header, &mut data);
        }
        header.set_size(data.len() as u64);
        header.set_cksum();
        target.append(&header, data.as_slice()).unwrap();
    }
    if link {
        let mut header = tar::Header::new_ustar();
        header.set_path("base/linked").unwrap();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_link_name("../outside").unwrap();
        header.set_size(0);
        header.set_cksum();
        target.append(&header, &[][..]).unwrap();
    }
    let bytes = target.into_inner().unwrap().finish().unwrap();
    Entry::file(ARCHIVE, bytes)
}

#[test]
fn archive_is_inspected_even_if_pinned() {
    let shipped = Entry::file(ARCHIVE, fs::read(repository().join(ARCHIVE)).unwrap());
    assert!(
        scan_archive(&shipped, true).is_empty(),
        "{:?}",
        scan_archive(&shipped, true)
    );
    let changed = mutate_base(
        "base/instance.json",
        |_, bytes| {
            let mut value: Value = serde_json::from_slice(bytes).unwrap();
            value["name"] = INTERNAL_IDENTIFIERS.last().unwrap().to_uppercase().into();
            *bytes = serde_json::to_vec(&value).unwrap();
        },
        false,
    );
    assert!(
        scan_archive(&changed, true)
            .iter()
            .any(|p| p.contains("private identifier/path"))
    );
    let changed = mutate_base(
        "base/.matrix/operator.json",
        |_, bytes| {
            let mut value: Value = serde_json::from_slice(bytes).unwrap();
            value["token"] = "a".repeat(64).into();
            *bytes = serde_json::to_vec(&value).unwrap();
        },
        false,
    );
    assert!(
        scan_archive(&changed, true)
            .iter()
            .any(|p| p.contains("not a known synthetic token"))
    );
    let changed = mutate_base(
        "base",
        |header, _| header.set_username("user").unwrap(),
        false,
    );
    assert!(
        scan_archive(&changed, true)
            .iter()
            .any(|p| p.contains("non-neutral fixture metadata"))
    );
    let changed = mutate_base("", |_, _| {}, true);
    assert!(
        scan_archive(&changed, true)
            .iter()
            .any(|p| p.contains("link or special member"))
    );
}

#[test]
fn ephemeral_credentials_are_never_in_the_transcript() {
    let actual = fs::read(repository().join(TRANSCRIPT)).unwrap();
    assert!(
        fixture_tokens(TRANSCRIPT, &actual).is_empty(),
        "{:?}",
        fixture_tokens(TRANSCRIPT, &actual)
    );
    assert!(!fixture_tokens("fixture.json", br#"{"cursor":"signed-example-value"}"#).is_empty());
    assert!(!fixture_tokens("fixture.json", br#"{"token":"unreviewed-example-value"}"#).is_empty());
    assert!(
        fixture_tokens(
            "fixture.json",
            &serde_json::to_vec(
                &json!({"type":"object","properties":{"cursor":{"type":"string"}}})
            )
            .unwrap()
        )
        .is_empty()
    );
    assert!(
        !fixture_tokens(
            "fixture.json",
            br#"{"type":"object","properties":{"cursor":"signed-example-value"}}"#
        )
        .is_empty()
    );
}

#[test]
fn worktree_enumerates_tracked_and_new_nonignored_files() {
    let tmp = TempDir::new("hygiene");
    let root = tmp.0.canonicalize().unwrap();
    support::git(&root, &["init", "-q"]);
    fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(root.join("tracked.md"), "example\n").unwrap();
    fs::write(root.join("ignored.txt"), "private untracked build output\n").unwrap();
    support::git(&root, &["add", ".gitignore", "tracked.md"]);
    fs::write(root.join("new.md"), "example\n").unwrap();
    let paths: BTreeSet<String> = worktree_entries(&root)
        .unwrap()
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(
        paths,
        [".gitignore", "tracked.md", "new.md"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
}

#[test]
fn docs_index_covers_all_docs() {
    let docs = repository().join("docs");
    let index = fs::read_to_string(docs.join("INDEX.md")).unwrap();
    let regex = regex::Regex::new(r"\]\(([^)]+\.md)\)").unwrap();
    let links: BTreeSet<String> = regex
        .captures_iter(&index)
        .map(|c| c[1].to_owned())
        .collect();
    let paths: BTreeSet<String> = fs::read_dir(docs)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|p| p.ends_with(".md") && p != "INDEX.md")
        .collect();
    assert_eq!(links, paths);
}

#[test]
fn specs_are_scanned_as_tracked_and_untracked_files() {
    let tmp = TempDir::new("hygiene-specs");
    let root = tmp.0.canonicalize().unwrap();
    support::git(&root, &["init", "-q"]);
    fs::create_dir(root.join("specs")).unwrap();
    fs::write(
        root.join("specs/README.md"),
        format!("{}\n", INTERNAL_IDENTIFIERS.last().unwrap()),
    )
    .unwrap();
    support::git(&root, &["add", "specs/README.md"]);
    fs::write(root.join("specs/vasco-spec.ts"), "a".repeat(64)).unwrap();
    let problems = check(&worktree_entries(&root).unwrap(), &Allowlist::default());
    assert!(problems.contains(&"specs/README.md:1: private identifier/path".into()));
    assert!(
        problems.contains(&"specs/vasco-spec.ts:1: unreviewed long hexadecimal literal".into())
    );
}

#[test]
fn git_ref_inspection_and_ancestor_symlinks_do_not_follow_outside() {
    let tmp = TempDir::new("hygiene-ref");
    let root = tmp.0.join("repo");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("dir")).unwrap();
    fs::write(root.join("dir/row.md"), "committed").unwrap();
    support::checkpoint_base(&root);
    let committed = ref_entries(&root, "HEAD").unwrap();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].data, b"committed");
    let outside = tmp.0.join("other");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("row.md"), "outside").unwrap();
    fs::remove_dir_all(root.join("dir")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
    let entries = worktree_entries(&root).unwrap();
    assert!(entries.iter().any(|entry| entry.path == "dir/row.md"
        && entry.kind == Kind::Unsupported
        && entry.data.is_empty()));
    assert_eq!(ref_entries(&root, "HEAD").unwrap()[0].data, b"committed");
    assert!(ref_entries(&root, "--help").is_err());
}

#[test]
fn language_gate_allows_only_vasco_typescript() {
    assert!(allowed_source_language("specs/vasco-spec.ts"));
    for path in [
        "tools/example.py",
        "runtime/entry.js",
        "other.ts",
        "launch.c",
        "runner.capnp",
    ] {
        assert!(!allowed_source_language(path));
    }
    assert!(allowed_source_language(
        Path::new("crates/zion/src/main.rs").to_str().unwrap()
    ));
}

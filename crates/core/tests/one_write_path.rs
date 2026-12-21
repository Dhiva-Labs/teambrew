//! One write path (plan, section 5): no code outside the service layer
//! writes to a content table. The service layer is `crates/core/src/service`
//! plus, for each slice, `crates/core/src/features/<slice>/service.rs` or
//! `features/<slice>/service/` (docs/dev/SLICES.md). With the completeness test (log_rules.rs),
//! which checks that every service write is logged, every change to the
//! workspace is in the activity log.

use std::path::{Path, PathBuf};

use teambrew_core::service::fields::CONTENT_TABLES;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// `text` contains `pat` not followed by more of an identifier, so
/// `delete from comment` doesn't match `delete from comment_fts`.
fn names_table(text: &str, pat: &str) -> bool {
    text.match_indices(pat)
        .any(|(i, _)| !text[i + pat.len()..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_'))
}

#[test]
fn only_the_service_layer_writes_content_tables() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for src in ["crates/core/src", "crates/cli/src"] {
        rust_files(&root.join(src), &mut files);
    }
    assert!(files.len() > 10);
    let service = root.join("crates/core/src/service").canonicalize().unwrap();
    let features = root.join("crates/core/src/features").canonicalize().unwrap();
    let in_slice_service = |f: &Path| {
        f.strip_prefix(&features).is_ok_and(|rel| {
            let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            parts.len() >= 2 && (parts[1] == "service.rs" || (parts[1] == "service" && parts.len() > 2))
        })
    };
    let mut found = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap().to_ascii_lowercase();
        let squashed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let canon = f.canonicalize().unwrap();
        let in_service = canon.starts_with(&service) || in_slice_service(&canon);
        for t in CONTENT_TABLES {
            for pat in [
                format!("insert into {t} "),
                format!("insert into {t}("),
                format!("update {t} set"),
                format!("delete from {t}"),
            ] {
                if names_table(&squashed, &pat) && !in_service {
                    found.push(format!("{}: {pat}", f.display()));
                }
            }
        }
    }
    assert!(found.is_empty(), "content tables written outside the service layer:\n{}", found.join("\n"));
}

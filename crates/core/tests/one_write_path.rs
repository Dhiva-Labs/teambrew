//! One write path (plan, section 5): no code outside the service layer
//! writes to a content table. With the completeness test (log_rules.rs),
//! which checks that every service write is logged, every change to the
//! workspace is in the activity log.

use std::path::{Path, PathBuf};

use crewline_core::service::fields::CONTENT_TABLES;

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

#[test]
fn only_the_service_layer_writes_content_tables() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for src in ["crates/core/src", "crates/cli/src"] {
        rust_files(&root.join(src), &mut files);
    }
    assert!(files.len() > 10);
    let service = root.join("crates/core/src/service").canonicalize().unwrap();
    let mut found = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap().to_ascii_lowercase();
        let squashed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let in_service = f.canonicalize().unwrap().starts_with(&service);
        for t in CONTENT_TABLES {
            for pat in [
                format!("insert into {t} "),
                format!("insert into {t}("),
                format!("update {t} set"),
                format!("delete from {t}"),
            ] {
                if squashed.contains(&pat) && !in_service {
                    found.push(format!("{}: {pat}", f.display()));
                }
            }
        }
    }
    assert!(found.is_empty(), "content tables written outside the service layer:\n{}", found.join("\n"));
}

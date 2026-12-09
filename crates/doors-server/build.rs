//! Bakes the Terms of Use version into the binary from TERMS.md's
//! `**Version:** <date>` line, so the boot prompt and the file cannot drift.
//! TERMS.md is at the repo root in the public repo (`public/TERMS.md` beside
//! the workspace in the repo it is cut from).

use std::path::{Path, PathBuf};

fn find_terms() -> PathBuf {
    let start = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    for dir in start.ancestors() {
        for rel in ["TERMS.md", "public/TERMS.md"] {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("TERMS.md not found above {}", start.display());
}

fn version_line(path: &Path) -> String {
    let text = std::fs::read_to_string(path).expect("read TERMS.md");
    text.lines()
        .find_map(|line| line.trim().strip_prefix("**Version:**").map(|v| v.trim().to_owned()))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| panic!("no **Version:** line in {}", path.display()))
}

fn main() {
    let terms = find_terms();
    println!("cargo:rerun-if-changed={}", terms.display());
    println!("cargo:rustc-env=DOORS_TERMS_VERSION={}", version_line(&terms));
}

use std::fmt::Write;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-env-changed=PROOFKIN_RELEASE_REPO");
    if let Ok(repo) = std::env::var("PROOFKIN_RELEASE_REPO") {
        println!("cargo::rustc-env=PROOFKIN_RELEASE_REPO={repo}");
    }
    let target = std::env::var("TARGET").expect("Cargo sets TARGET");
    println!("cargo::rustc-env=PROOFKIN_TARGET={target}");
    ui_bundle();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // In debug builds, clap's generated code for the whole command tree can
    // overflow the default 1 MiB stack before it dispatches any command.
    let stack = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => "/STACK:4194304",
        Ok("gnu") => "-Wl,--stack,4194304",
        _ => return,
    };
    println!("cargo:rustc-link-arg-bin=proofkin={stack}");
}

/// Writes `$OUT_DIR/ui_bundle.rs`, which src/ui/bundle.rs includes: the web UI's bundle in the
/// folder PROOFKIN_UI_BUNDLE names, relative to the crate, when it's set. scripts/bundle-ui.mjs
/// makes it for a release build. Without it the page loads each script on its own
/// (docs/develop.md).
fn ui_bundle() {
    println!("cargo::rerun-if-env-changed=PROOFKIN_UI_BUNDLE");
    let code = match std::env::var("PROOFKIN_UI_BUNDLE") {
        Ok(dir) if !dir.trim().is_empty() => {
            let root = std::env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
            let dir = Path::new(&root).join(dir.trim());
            println!("cargo::rerun-if-changed={}", dir.display());
            ui_bundle_code(&dir).unwrap_or_else(|e| {
                panic!("PROOFKIN_UI_BUNDLE: {e}; run scripts/bundle-ui.mjs first")
            })
        }
        _ => "None\n".to_string(),
    };
    let out = std::env::var("OUT_DIR").expect("Cargo sets OUT_DIR");
    let path = Path::new(&out).join("ui_bundle.rs");
    std::fs::write(&path, code).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
}

/// The code that embeds the bundle in the absolute folder `dir`: the bundles its scripts.txt
/// lists, in that order, each with its source map beside it. The image's Dockerfile builds the
/// dependencies with this file alone, so it keeps this here rather than in src/.
pub fn ui_bundle_code(dir: &Path) -> Result<String, String> {
    if !dir.is_absolute() {
        return Err(format!("{} must be an absolute folder", dir.display()));
    }
    let list = dir.join("scripts.txt");
    let text = std::fs::read_to_string(&list)
        .map_err(|e| format!("can't read {}: {e}", list.display()))?;
    let names: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if names.is_empty() {
        return Err(format!("{} lists no bundles", list.display()));
    }
    let mut scripts = Vec::new();
    let mut files = String::new();
    for (index, name) in names.iter().enumerate() {
        if !is_bundle_name(name) || names[..index].contains(name) {
            return Err(format!(
                "{} lists {name:?}: each bundle is named once, as bundle-1.js",
                list.display()
            ));
        }
        scripts.push(format!("{name:?}"));
        for file in [name.to_string(), format!("{name}.map")] {
            let path = dir.join(&file);
            if !path.is_file() {
                return Err(format!("{} is missing", path.display()));
            }
            let path = path
                .to_str()
                .ok_or_else(|| format!("{} isn't a UTF-8 path", path.display()))?;
            writeln!(files, "        ({file:?}, include_str!({path:?})),")
                .expect("writing to a String");
        }
    }
    Ok(format!(
        "Some(Bundle {{\n    scripts: &[{}],\n    files: &[\n{files}    ],\n}})\n",
        scripts.join(", ")
    ))
}

/// A bundle's file name: `bundle-`, letters, digits or dashes, and `.js`. It can't be one of
/// the separate scripts' names, which have routes of their own.
fn is_bundle_name(name: &str) -> bool {
    name.strip_prefix("bundle-")
        .and_then(|rest| rest.strip_suffix(".js"))
        .is_some_and(|stem| {
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

//! The web UI's scripts bundled for a release build (scripts/bundle-ui.mjs, docs/develop.md).
//! A build with PROOFKIN_UI_BUNDLE set embeds the bundle in that folder: the page then loads
//! its few minified files, whose source maps are served beside them, in place of the scripts
//! between ui/index.html's bundle markers. Without it, as in development, the page loads
//! each script on its own.

use axum::{Router, routing::get};
use std::borrow::Cow;

// The tests run build.rs's code that embeds a bundle folder; the rest of it is for Cargo.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../../build.rs"]
mod build_script;

const START: &str = "<!-- bundled: scripts -->";
const END: &str = "<!-- /bundled -->";

pub(super) struct Bundle {
    /// The bundles, in the order the page loads them.
    scripts: &'static [&'static str],
    /// Each bundle and its source map, by file name.
    files: &'static [(&'static str, &'static str)],
}

/// The bundle build.rs embedded, if the build had one.
pub(super) static EMBEDDED: Option<Bundle> = include!(concat!(env!("OUT_DIR"), "/ui_bundle.rs"));

/// The page, loading the bundle's scripts in place of the marked ones when there is a bundle.
pub(super) fn page<'a>(index: &'a str, bundle: Option<&Bundle>) -> Cow<'a, str> {
    let Some(bundle) = bundle else {
        return Cow::Borrowed(index);
    };
    let Some(start) = index.find(START) else {
        return Cow::Borrowed(index);
    };
    let Some(end) = index[start..].find(END).map(|at| start + at + END.len()) else {
        return Cow::Borrowed(index);
    };
    let line = index[..start].rfind('\n').map_or(0, |at| at + 1);
    let indent = &index[line..start];
    let indent = if indent.trim().is_empty() { indent } else { "" };
    let newline = if index[start..end].contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let tags = bundle
        .scripts
        .iter()
        .map(|name| format!("<script src=\"/{name}?v={{{{version}}}}\" defer></script>"))
        .collect::<Vec<_>>()
        .join(&format!("{newline}{indent}"));
    Cow::Owned(format!("{}{tags}{}", &index[..start], &index[end..]))
}

/// Routes that serve the bundle's scripts and source maps; none without a bundle. Each is a
/// built-in file: kept for good when asked for by this release's version, as the page asks.
pub(super) fn routes<S: Clone + Send + Sync + 'static>(
    bundle: Option<&'static Bundle>,
) -> Router<S> {
    bundle.into_iter().flat_map(|bundle| bundle.files).fold(
        Router::new(),
        |router, &(name, body)| {
            let kind = if name.ends_with(".map") {
                "application/json; charset=utf-8"
            } else {
                "text/javascript; charset=utf-8"
            };
            router.route(
                &format!("/{name}"),
                get(move || async move { super::built_in(kind, body) }),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    static FIXTURE: Bundle = Bundle {
        scripts: &["bundle-1.js", "bundle-2.js"],
        files: &[
            (
                "bundle-1.js",
                include_str!("../../tests/fixtures/ui-bundle/bundle-1.js"),
            ),
            (
                "bundle-1.js.map",
                include_str!("../../tests/fixtures/ui-bundle/bundle-1.js.map"),
            ),
            (
                "bundle-2.js",
                include_str!("../../tests/fixtures/ui-bundle/bundle-2.js"),
            ),
            (
                "bundle-2.js.map",
                include_str!("../../tests/fixtures/ui-bundle/bundle-2.js.map"),
            ),
        ],
    };

    fn fixture_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui-bundle")
    }

    /// The script tags between the page's markers, as their file names.
    fn marked_scripts(index: &str) -> Vec<&str> {
        let start = index.find(START).expect("the page marks its scripts");
        let end = index.find(END).expect("the page ends its scripts' mark");
        index[start + START.len()..end]
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.strip_prefix("<script src=\"/")
                    .and_then(|rest| rest.strip_suffix("?v={{version}}\" defer></script>"))
                    .unwrap_or_else(|| panic!("only script tags are marked: {line}"))
            })
            .collect()
    }

    #[test]
    fn the_page_loads_the_bundles_in_place_of_the_separate_scripts() {
        let index = super::super::INDEX_HTML;
        assert_eq!(index.matches(START).count(), 1);
        assert_eq!(index.matches(END).count(), 1);
        let separate = marked_scripts(index);
        assert!(separate.contains(&"app.js") && separate.contains(&"plan-text.js"));

        let page = page(index, Some(&FIXTURE));
        let first = page
            .find("<script src=\"/bundle-1.js?v={{version}}\" defer></script>")
            .expect("the first bundle");
        let second = page
            .find("<script src=\"/bundle-2.js?v={{version}}\" defer></script>")
            .expect("the second bundle");
        assert!(first < second, "{page}");
        assert_eq!(page.matches("<script").count(), 2, "{page}");
        for name in separate {
            assert!(
                !page.contains(&format!("src=\"/{name}?")),
                "{name} in {page}"
            );
        }
        assert!(!page.contains(START) && !page.contains(END));
        // Everything around the marked scripts stays as it was.
        let start = index.find(START).unwrap();
        let end = index.find(END).unwrap() + END.len();
        assert!(page.starts_with(&index[..start]));
        assert!(page.ends_with(&index[end..]));
        assert!(page.contains("<link rel=\"stylesheet\" href=\"/app.css?v={{version}}\">"));
    }

    #[test]
    fn the_bundles_keep_the_pages_indent_and_line_ends() {
        for newline in ["\n", "\r\n"] {
            let index = [
                "<head>",
                "  <!-- bundled: scripts -->",
                "  <script src=\"/a.js?v={{version}}\" defer></script>",
                "  <!-- /bundled -->",
                "</head>",
            ]
            .join(newline);
            let expected = [
                "<head>",
                "  <script src=\"/bundle-1.js?v={{version}}\" defer></script>",
                "  <script src=\"/bundle-2.js?v={{version}}\" defer></script>",
                "</head>",
            ]
            .join(newline);
            assert_eq!(page(&index, Some(&FIXTURE)), expected);
        }
    }

    #[test]
    fn without_a_bundle_or_its_markers_the_page_loads_each_script_on_its_own() {
        let index = super::super::INDEX_HTML;
        assert!(matches!(page(index, None), Cow::Borrowed(same) if same == index));
        let unmarked = "<script src=\"/app.js?v={{version}}\" defer></script>";
        assert!(matches!(page(unmarked, Some(&FIXTURE)), Cow::Borrowed(same) if same == unmarked));
        let unended = "<!-- bundled: scripts -->\n<script src=\"/app.js\"></script>";
        assert!(matches!(page(unended, Some(&FIXTURE)), Cow::Borrowed(same) if same == unended));
    }

    /// Sends a GET for `path` to `app` and returns its status line, headers and body.
    async fn fetch(app: Router, path: &str) -> (String, String, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        server.abort();
        let (head, body) = reply.split_once("\r\n\r\n").expect("a whole reply");
        let (status, headers) = head.split_once("\r\n").unwrap_or((head, ""));
        (
            status.to_string(),
            headers.to_ascii_lowercase(),
            body.to_string(),
        )
    }

    #[tokio::test]
    async fn the_bundles_and_their_source_maps_are_served_with_their_types() {
        for (name, body) in FIXTURE.files {
            let (status, headers, served) =
                fetch(routes(Some(&FIXTURE)), &format!("/{name}")).await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{name}");
            let kind = if name.ends_with(".map") {
                "content-type: application/json; charset=utf-8"
            } else {
                "content-type: text/javascript; charset=utf-8"
            };
            assert!(headers.contains(kind), "{name}: {headers}");
            assert!(
                headers.contains("x-content-type-options: nosniff"),
                "{headers}"
            );
            assert_eq!(&served, body, "{name}");
        }
        let (status, _, _) = fetch(routes(None), "/bundle-1.js").await;
        assert_eq!(status, "HTTP/1.1 404 Not Found");
    }

    /// #3183: a bundle the page asks for by this release's version is kept for good, as every
    /// other file the page loads is, so a repeat visit sends none of it again; asked for without
    /// that version, as a source map is, it is revalidated.
    #[tokio::test]
    async fn a_bundle_asked_for_by_this_releases_version_is_kept_for_good() {
        let served = || {
            routes(Some(&FIXTURE))
                .layer(axum::middleware::from_fn(super::super::caching::caching))
                .layer(axum::middleware::from_fn(super::super::compress::compress))
        };
        let version = env!("CARGO_PKG_VERSION");
        for name in FIXTURE.scripts {
            let (status, headers, _) = fetch(served(), &format!("/{name}?v={version}")).await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{name}");
            assert!(
                headers.contains("cache-control: public, max-age=31536000, immutable"),
                "{name}: {headers}"
            );
        }
        for path in ["/bundle-1.js", "/bundle-1.js?v=0.0.1", "/bundle-1.js.map"] {
            let (status, headers, _) = fetch(served(), path).await;
            assert_eq!(status, "HTTP/1.1 200 OK", "{path}");
            assert!(
                headers.contains("cache-control: no-cache"),
                "{path}: {headers}"
            );
            assert!(!headers.contains("immutable"), "{path}: {headers}");
        }
    }

    #[test]
    fn the_build_embeds_the_bundle_folder_in_its_listed_order() {
        let dir = fixture_dir();
        let file = |name: &str| format!("{:?}", dir.join(name).to_str().unwrap());
        let expected = format!(
            "Some(Bundle {{\n    scripts: &[\"bundle-1.js\", \"bundle-2.js\"],\n    files: &[\n\
             \x20       (\"bundle-1.js\", include_str!({})),\n\
             \x20       (\"bundle-1.js.map\", include_str!({})),\n\
             \x20       (\"bundle-2.js\", include_str!({})),\n\
             \x20       (\"bundle-2.js.map\", include_str!({})),\n    ],\n}})\n",
            file("bundle-1.js"),
            file("bundle-1.js.map"),
            file("bundle-2.js"),
            file("bundle-2.js.map"),
        );
        assert_eq!(build_script::ui_bundle_code(&dir).unwrap(), expected);
    }

    #[test]
    fn the_build_refuses_a_bundle_folder_it_cant_embed_whole() {
        let refused = |scripts: &str, files: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("scripts.txt"), scripts).unwrap();
            for file in files {
                std::fs::write(dir.path().join(file), "x").unwrap();
            }
            build_script::ui_bundle_code(dir.path()).unwrap_err()
        };
        let both = ["bundle-1.js", "bundle-1.js.map"];
        assert!(refused("bundle-1.js\n", &["bundle-1.js"]).contains("bundle-1.js.map is missing"));
        assert!(refused("bundle-1.js\n", &["bundle-1.js.map"]).contains("bundle-1.js is missing"));
        assert!(refused("\n", &both).contains("lists no bundles"));
        assert!(refused("app.js\n", &["app.js", "app.js.map"]).contains("\"app.js\""));
        assert!(refused("bundle-1.js\nbundle-1.js\n", &both).contains("named once"));
        assert!(refused("../bundle-1.js\n", &both).contains("\"../bundle-1.js\""));
        assert!(
            build_script::ui_bundle_code(Path::new("tests/fixtures/ui-bundle"))
                .unwrap_err()
                .contains("must be an absolute folder")
        );
        let missing = tempfile::tempdir().unwrap();
        assert!(
            build_script::ui_bundle_code(missing.path())
                .unwrap_err()
                .contains("scripts.txt")
        );
    }
}

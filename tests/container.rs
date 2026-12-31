//! The container image and its VPS setup (issue #1057, docs/vps.md): the Dockerfile, the
//! compose file with its reverse proxy, the workflows that build, smoke-test and publish the
//! image, and the health check the image runs.

use std::path::Path;
use std::process::Command;

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

/// A file of the repository, with LF line endings whatever the checkout's.
fn repo_file(path: &str) -> String {
    raw_repo_file(path).replace("\r\n", "\n")
}

fn raw_repo_file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The instructions of the Dockerfile's last stage (the image that ships).
fn final_stage(dockerfile: &str) -> &str {
    let start = dockerfile.rfind("\nFROM ").expect("a FROM line");
    &dockerfile[start + 1..]
}

#[test]
fn the_image_builds_the_locked_release_and_runs_it_as_a_non_root_user_without_a_shell() {
    let dockerfile = repo_file("Dockerfile");
    assert!(dockerfile.contains("cargo build --release --locked"));
    let image = final_stage(&dockerfile);
    let from = image.lines().next().unwrap();
    // Distroless: no shell, no package manager; its nonroot tag is user 65532.
    assert!(
        from.starts_with("FROM gcr.io/distroless/cc-debian12:nonroot"),
        "{from}"
    );
    assert!(image.contains("\nUSER 65532:65532\n"), "{image}");
    assert!(
        !image.contains("\nRUN "),
        "the final stage runs nothing: it has no shell"
    );
    assert!(image.contains("PROOFKIN_SECRET_STORE=file"));
    assert!(image.contains("PROOFKIN_IMAGE="));
    assert!(image.contains("STOPSIGNAL SIGINT"));
    assert!(
        image.contains(r#"CMD ["/usr/local/bin/proofkin", "ui", "health", "--port", "7420"]"#),
        "{image}"
    );
    assert!(
        image.contains(r#""--ui", "--ui-port", "7420", "--ui-listen", "0.0.0.0", "--no-open""#),
        "{image}"
    );
    // The identity key is never part of the image: no instruction names it, and the build
    // context leaves out the files the guide has you make.
    for line in dockerfile.lines().filter(|line| !line.starts_with('#')) {
        assert!(!line.to_lowercase().contains("identity"), "{line}");
    }
    let ignored = repo_file(".dockerignore");
    for kept_out in ["target", ".git", "deploy/.env", "**/proofkin_identity"] {
        assert!(ignored.lines().any(|line| line == kept_out), "{kept_out}");
    }
}

#[test]
fn the_compose_file_publishes_only_tls_and_the_peer_port_and_mounts_the_identity_read_only() {
    let compose = repo_file("deploy/compose.yaml");
    // Every published port: Caddy's 443 and the agent's UDP peer port, never the web UI's.
    let mut published = Vec::new();
    let mut in_ports = false;
    for line in compose.lines() {
        let trimmed = line.trim();
        if trimmed == "ports:" {
            in_ports = true;
        } else if in_ports && trimmed.starts_with("- ") {
            published.push(trimmed.trim_start_matches("- ").to_owned());
        } else if in_ports && !trimmed.starts_with('#') {
            in_ports = false;
        }
    }
    assert_eq!(
        published,
        [
            "${PROOFKIN_PEER_PORT:-7777}:${PROOFKIN_PEER_PORT:-7777}/udp",
            "443:443/tcp",
            "443:443/udp",
        ]
    );
    assert!(
        !compose.contains("7420:"),
        "the web UI's port is never published"
    );
    // The web UI on a network only Caddy shares, which has no way out.
    assert!(compose.contains("  ui:\n    internal: true\n"), "{compose}");
    assert!(compose.contains("      - --ui-listen\n      - 0.0.0.0\n"));
    assert!(compose.contains("      - proofkin-data:/data\n"));
    // The identity key from a mounted file, outside the image and the compose file.
    assert!(compose.contains("PROOFKIN_IDENTITY_FILE: /run/secrets/proofkin_identity"));
    assert!(compose.contains("secrets:\n  proofkin_identity:\n"));
    assert!(
        compose.contains(
            r#"test: ["CMD", "/usr/local/bin/proofkin", "ui", "health", "--port", "7420"]"#
        )
    );
    assert!(compose.contains("condition: service_healthy"));
    for hardening in [
        "read_only: true",
        "cap_drop:\n      - ALL",
        "no-new-privileges:true",
    ] {
        assert!(compose.contains(hardening), "{hardening}");
    }

    // Caddy keeps the Host header and sets the X-Forwarded-* headers itself (#993): nothing
    // here rewrites them.
    let caddyfile = repo_file("deploy/Caddyfile");
    assert!(caddyfile.contains("{$PROOFKIN_DOMAIN} {"));
    assert!(caddyfile.contains("reverse_proxy proofkin:7420 {"));
    assert!(!caddyfile.contains("header_up"), "{caddyfile}");
    let example = repo_file("deploy/.env.example");
    assert!(example.contains("PROOFKIN_DOMAIN="));
    assert!(example.contains("PROOFKIN_IDENTITY_KEY=./proofkin_identity"));
    let ignored = repo_file(".gitignore");
    assert!(
        ignored
            .lines()
            .any(|line| line == "deploy/proofkin_identity")
    );
    assert!(ignored.lines().any(|line| line == "deploy/.env"));
}

#[test]
fn ci_smoke_tests_the_image_and_a_release_pushes_it_tagged_with_its_version() {
    let ci = repo_file(".github/workflows/ci.yml");
    assert!(ci.contains("          tags: proofkin:ci\n          load: true\n"));
    assert!(ci.contains("bash scripts/image-smoke.sh proofkin:ci"));
    assert!(ci.contains("docker compose config -q"));

    let release = repo_file(".github/workflows/release.yml");
    let smoke = release
        .find("bash scripts/image-smoke.sh")
        .expect("the release smoke-tests the image");
    let push = release.find("docker push").expect("the release pushes it");
    assert!(smoke < push, "smoke-tested before it's pushed");
    assert!(release.contains("packages: write"));
    assert!(release.contains(r#"-t "$image:${GITHUB_REF_NAME#v}-${{ matrix.arch }}""#));
    assert!(release.contains(r#"tags=(-t "$image:$version")"#));
    assert!(release.contains("docker buildx imagetools create"));

    // What the smoke test checks, in the order the issue asks.
    let script = repo_file("scripts/image-smoke.sh");
    for check in [
        "the image has a shell",
        "is readable by others",
        r#"[ "$health" = "healthy" ]"#,
        "/api/state",
        r#"[ "$proxied" = "401" ]"#,
        r#"[ "$direct" = "403" ]"#,
        "the agent's log shows the identity key",
        "the profile volume holds the identity key",
    ] {
        assert!(script.contains(check), "{check}");
    }
    assert!(
        !raw_repo_file("scripts/image-smoke.sh").contains('\r'),
        "scripts run in bash: LF line endings"
    );
}

/// #3183: a release's image serves the web UI's scripts bundled, as the release's binaries do.
/// Its job bundles them with the esbuild the build job pins, into a folder of the build context
/// (.dockerignore leaves out target/), before it builds the image naming that folder; the
/// Dockerfile hands it to Proofkin's build, after the dependencies' layer. Without the argument,
/// as CI's image and `docker build -t proofkin .` are built, the page loads each script.
#[test]
fn the_release_image_embeds_the_web_uis_bundle_as_the_release_binaries_do() {
    let release = repo_file(".github/workflows/release.yml");
    let start = release.find("\n  image:\n").expect("the image job");
    let end = release[start..]
        .find("\n  image-manifest:\n")
        .map_or(release.len(), |at| start + at);
    let image = &release[start..end];
    let bundle = image
        .find("        run: node scripts/bundle-ui.mjs ui-bundle\n")
        .expect("the image job bundles the web UI");
    let build = image.find("docker build").expect("the image's build");
    assert!(bundle < build, "{image}");
    assert!(
        image[build..].contains("--build-arg PROOFKIN_UI_BUNDLE=ui-bundle \\\n"),
        "{image}"
    );
    let pins: Vec<&str> = release
        .lines()
        .filter_map(|line| line.trim().strip_prefix("ESBUILD_VERSION: "))
        .collect();
    assert!(pins.len() >= 2, "{pins:?}");
    assert!(pins.iter().all(|pin| *pin == pins[0]), "{pins:?}");
    assert!(
        image[..build].contains(&format!("ESBUILD_VERSION: {}\n", pins[0])),
        "{image}"
    );
    let ignored = repo_file(".dockerignore");
    assert!(
        !ignored
            .lines()
            .any(|line| line.trim_end_matches('/') == "ui-bundle"),
        "{ignored}"
    );

    let dockerfile = repo_file("Dockerfile");
    let dependencies = dockerfile
        .find("&& touch src/lib.rs \\\n")
        .expect("the dependencies' layer");
    let arg = dockerfile
        .find("\nARG PROOFKIN_UI_BUNDLE=\n")
        .expect("an empty PROOFKIN_UI_BUNDLE by default");
    let env = dockerfile
        .find("\nENV PROOFKIN_UI_BUNDLE=${PROOFKIN_UI_BUNDLE}\n")
        .expect("the bundle folder handed to the build");
    let proofkin = dockerfile
        .find("RUN touch src/main.rs src/lib.rs \\\n")
        .expect("Proofkin's build");
    assert!(
        dependencies < arg && arg < env && env < proofkin,
        "{dockerfile}"
    );
}

#[test]
fn ci_builds_the_image_only_on_main_or_when_what_it_is_built_from_changes_with_a_layer_cache() {
    let ci = repo_file(".github/workflows/ci.yml");
    let section = |name: &str| {
        let start = ci
            .find(&format!("\n  {name}:\n"))
            .unwrap_or_else(|| panic!("a job {name}"));
        let rest = &ci[start + 1..];
        let end = rest[1..].find("\n\n  ").map_or(rest.len(), |end| end + 1);
        rest[..end].to_owned()
    };

    // Pull requests check which files they change; a Rust-only change leaves the image alone.
    let changes = section("changes");
    assert!(
        changes.contains("    if: github.event_name == 'pull_request'\n"),
        "{changes}"
    );
    assert!(changes.contains("uses: dorny/paths-filter@"), "{changes}");
    let filter = &changes[changes
        .find("            image:\n")
        .expect("an image filter")..];
    for input in [
        "Dockerfile",
        "'deploy/**'",
        "scripts/image-smoke.sh",
        "Cargo.toml",
        "Cargo.lock",
        "'.cargo/**'",
    ] {
        assert!(
            filter.contains(&format!("              - {input}\n")),
            "{input} in {filter}"
        );
    }
    for rust_only in ["src", "tests", "ui", "docs", "README.md"] {
        assert!(!filter.contains(&format!("- {rust_only}")), "{filter}");
        assert!(!filter.contains(&format!("- '{rust_only}")), "{filter}");
    }

    // The image: on main, or when the filter says so (or couldn't say).
    let image = section("image");
    assert!(image.contains("    needs: changes\n"), "{image}");
    for condition in [
        "!cancelled()",
        "github.event_name == 'push'",
        "needs.changes.outputs.image == 'true'",
    ] {
        assert!(image.contains(condition), "{condition} in {image}");
    }
    // Built with buildx, its layers in GitHub Actions' cache.
    assert!(
        image.contains("uses: docker/setup-buildx-action@"),
        "{image}"
    );
    assert!(image.contains("uses: docker/build-push-action@"), "{image}");
    assert!(
        image.contains("cache-from: type=gha,scope=image\n"),
        "{image}"
    );
    assert!(
        image.contains("cache-to: type=gha,mode=max,scope=image\n"),
        "{image}"
    );
    assert!(!image.contains("push: true"), "never pushed here: {image}");

    // The dependencies build in a layer of their own, before the sources are copied, and no
    // cache mount hides the build from the layer cache.
    let dockerfile = repo_file("Dockerfile");
    let manifest = dockerfile
        .find("COPY Cargo.toml Cargo.lock build.rs ./\n")
        .expect("the manifest copied first");
    let sources = dockerfile.find("\nCOPY . .\n").expect("the sources copied");
    let builds: Vec<usize> = dockerfile
        .match_indices("cargo build --release --locked")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(builds.len(), 2, "{dockerfile}");
    assert!(manifest < builds[0] && builds[0] < sources && sources < builds[1]);
    // Cargo's settings before the first build: they keep it from downloading a runtime (#4914).
    let settings = dockerfile
        .find("\nCOPY .cargo .cargo\n")
        .expect(".cargo copied");
    assert!(settings < builds[0], "{dockerfile}");
    assert!(dockerfile.contains("COPY vendor vendor\n"), "{dockerfile}");
    assert!(
        dockerfile.contains("RUN touch src/main.rs src/lib.rs \\\n"),
        "{dockerfile}"
    );
    assert!(!dockerfile.contains("--mount=type=cache"), "{dockerfile}");
}

#[test]
fn ui_health_fails_when_no_web_ui_answers_on_the_port() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(EXE)
        .args(["ui", "health", "--port", &port.to_string()])
        .env("PROOFKIN_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!("the web UI doesn't answer at 127.0.0.1:{port}")),
        "{stderr}"
    );
}

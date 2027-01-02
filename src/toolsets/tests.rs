use super::*;

/// A checkout with these files.
fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        write(dir.path(), name, text);
    }
    dir
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn names(found: &Toolsets) -> Vec<&str> {
    found.folders.iter().map(|p| p.folder.as_str()).collect()
}

fn choice<'a>(found: &'a Toolsets, folder: &str, tool: Tool) -> Option<&'a Choice> {
    let project = found.folders.iter().find(|p| p.folder == folder);
    let project = project.unwrap_or_else(|| panic!("no {folder} in {found:#?}"));
    project.tools.get(&tool)
}

/// What counts for `tool` in `folder`, and its file.
fn asked(found: &Toolsets, folder: &str, tool: Tool) -> Option<String> {
    choice(found, folder, tool).map(|choice| choice.ask.to_string())
}

/// What a checkout of only `files` asks of `tool` at its top.
fn top(files: &[(&str, &str)], tool: Tool) -> Option<String> {
    asked(&resolve(checkout(files).path()), "", tool)
}

fn passed(found: &Toolsets) -> Vec<String> {
    found
        .passed_over
        .iter()
        .map(PassedOver::to_string)
        .collect()
}

fn project(framework: &str) -> String {
    format!("<Project><PropertyGroup>{framework}</PropertyGroup></Project>")
}

#[test]
fn each_folder_of_a_repository_gets_its_own_versions_and_their_files() {
    let suite = checkout(&[
        (
            "plugins/Acme.Plugins.csproj",
            &project("<TargetFrameworks>net462;net48</TargetFrameworks>"),
        ),
        (
            "platform/global.json",
            r#"{"sdk": {"version": "8.0.100", "rollForward": "latestFeature"}}"#,
        ),
        (
            "platform/orders/Orders.csproj",
            &project("<TargetFramework>net8.0</TargetFramework>"),
        ),
        (
            "platform/search/Search.csproj",
            &project("<TargetFramework>net10.0</TargetFramework>"),
        ),
        ("platform/search/tests/requirements.txt", ""),
        ("web/.nvmrc", "20\n"),
        (
            "web/package.json",
            r#"{"packageManager": "pnpm@10.15.0", "engines": {"node": ">=20"}}"#,
        ),
        (
            "runtime/pyproject.toml",
            "[project]\nname = \"ai\"\nrequires-python = \">=3.11,<3.12\"\n",
        ),
        ("runtime/tool/.python-version", "3.13\n"),
        ("docs/readme.md", "no project"),
    ]);
    let found = resolve(suite.path());
    assert_eq!(
        names(&found),
        [
            "platform",
            "plugins",
            "runtime",
            "web",
            "platform/orders",
            "platform/search",
            "runtime/tool",
            "platform/search/tests"
        ]
    );
    assert_eq!(passed(&found), [""; 0]);
    for (folder, tool, said) in [
        ("web", Tool::Node, "web/.nvmrc says 20"),
        (
            "web",
            Tool::Pnpm,
            "web/package.json (packageManager) says pnpm 10.15.0",
        ),
        (
            "runtime",
            Tool::Python,
            "runtime/pyproject.toml (requires-python) says >=3.11,<3.12",
        ),
        (
            "runtime/tool",
            Tool::Python,
            "runtime/tool/.python-version says 3.13",
        ),
        // A target framework counts only without a global.json.
        (
            "platform/orders",
            Tool::Dotnet,
            "platform/global.json says 8.0.100",
        ),
        (
            "plugins",
            Tool::Dotnet,
            "plugins/Acme.Plugins.csproj (TargetFrameworks) says net462;net48",
        ),
    ] {
        assert_eq!(asked(&found, folder, tool).unwrap(), said);
    }
    assert_eq!(asked(&found, "web", Tool::Python), None);

    // The one service on .NET 10 can't be built with the SDK that counts for it.
    let notes = |folder| choice(&found, folder, Tool::Dotnet).unwrap().notes(folder);
    assert_eq!(
        notes("platform/search"),
        [
            "platform/global.json says 8.0.100, platform/search/Search.csproj (TargetFramework) \
          says net10.0; the first counts"
        ]
    );
    assert_eq!(notes("platform/orders"), [""; 0]);
    assert_eq!(notes("platform/search/tests"), [""; 0], "said once");

    let python = &choice(&found, "runtime", Tool::Python).unwrap().ask;
    assert_eq!(python.fits("3.11.9"), Some(true));
    assert_eq!(python.fits("3.13.0"), Some(false));
}

#[test]
fn within_a_folder_the_first_file_in_the_designs_order_counts() {
    // Each tool's sources in order: without the first, the next one counts.
    let node = [
        (".nvmrc", "20.1\n", "20.1"),
        (".node-version", "# ours\nv20.2 # fixed\n", "v20.2"),
        (
            "package.json",
            r#"{"devEngines": {"runtime": [{"name": "deno"}, {"name": "node", "version": "20.3"}]}}"#,
            "20.3",
        ),
        (".tool-versions", "ruby 3.3.0\nnodejs 20.4 18.0\n", "20.4"),
        ("mise.toml", "[tools]\nnode = [\"20.5\", \"18\"]\n", "20.5"),
    ];
    let python = [
        (".python-version", "3.11.1\n3.12\n", "3.11.1"),
        (".tool-versions", "python 3.11.2 # fixed\n", "3.11.2"),
        (
            "mise.toml",
            "tools.python = { version = '3.11.3', postinstall = 'x' }\n",
            "3.11.3",
        ),
        (
            "pyproject.toml",
            "[project]\nclassifiers = [\n  \"a\", # one\n]\nrequires-python = '>=3.11'\n",
            ">=3.11",
        ),
    ];
    let java = [
        (".java-version", "21\n", "21"),
        (".tool-versions", "java 21.0.2\n", "21.0.2"),
        (
            "mise.toml",
            "[tools.java]\nversion = \"21.0.3\"\n",
            "21.0.3",
        ),
    ];
    let rust = [
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = \"1.90\"\n",
            "1.90",
        ),
        ("rust-toolchain", "1.91\n", "1.91"),
        ("Cargo.toml", "[package]\nrust-version = \"1.85\"\n", "1.85"),
    ];
    let go = [
        (
            "go.mod",
            "module a\n\ngo 1.22\ntoolchain go1.22.5\n",
            "1.22.5",
        ),
        (
            "go.work",
            "go 1.23 // at least\ntoolchain default\n",
            "1.23",
        ),
    ];
    let net10 = project("<TargetFramework>net10.0</TargetFramework>");
    let net9 = project("<TargetFramework>net9.0</TargetFramework>");
    let dotnet = [
        (
            "global.json",
            r#"{"sdk": {"version": "10.0.100"}}"#,
            "10.0.100",
        ),
        ("App.csproj", net10.as_str(), "net10.0"),
        ("Directory.Build.props", net9.as_str(), "net9.0"),
    ];
    /// A file, its text and the version it asks for.
    type Source<'a> = (&'a str, &'a str, &'a str);
    let cases: [(Tool, &[Source]); 6] = [
        (Tool::Node, &node),
        (Tool::Python, &python),
        (Tool::Java, &java),
        (Tool::Rust, &rust),
        (Tool::Go, &go),
        (Tool::Dotnet, &dotnet),
    ];
    for (tool, sources) in cases {
        for first in 0..sources.len() {
            let files: Vec<_> = sources[first..].iter().map(|s| (s.0, s.1)).collect();
            let found = resolve(checkout(&files).path());
            let ask = &choice(&found, "", tool).unwrap().ask;
            let (file, _, version) = sources[first];
            assert_eq!(ask.file, file, "{tool:?}");
            assert!(
                matches!(&ask.said, Said::Version(said) if said.version == version),
                "{version}: {ask:?}"
            );
        }
    }
    // Any white space may be between a go.mod's words.
    let go = |text| top(&[("go.mod", text)], Tool::Go).unwrap();
    let toolchain = "module a\n\ngo 1.22\ntoolchain\tgo1.23.0 // ours\n";
    assert_eq!(go(toolchain), "go.mod (toolchain) says 1.23.0");
    assert_eq!(go("module a\n\ngo \t 1.22\n"), "go.mod says 1.22");
    // The last of Node's is in the same file as its third.
    let both = r#"{"devEngines": {"runtime": {"name": "node", "version": "^20"}},
        "engines": {"node": ">=18"}}"#;
    let said = |text| top(&[("package.json", text)], Tool::Node).unwrap();
    assert_eq!(said(both), "package.json (devEngines.runtime) says ^20");
    let engines = r#"{"engines": {"node": ">=18"}}"#;
    assert_eq!(said(engines), "package.json (engines.node) says >=18");
}

#[test]
fn each_tool_comes_from_the_nearest_folder_upward_that_asks_for_it() {
    let app = checkout(&[
        (".nvmrc", "18\n"),
        (".python-version", "3.11\n"),
        ("package.json", r#"{"packageManager": "pnpm@10.15.0"}"#),
        ("apps/.node-version", "20\n"),
        ("apps/web/deep/package.json", "{}"),
        ("apps/web/deep/go.mod", "module a\ngo 1.22\n"),
        ("old/package.json", "{}"),
        ("old/package-lock.json", "{}"),
    ]);
    let found = resolve(app.path());
    let said = |folder, tool| asked(&found, folder, tool);
    let deep = "apps/web/deep";
    for (folder, tool, file) in [
        (deep, Tool::Node, "apps/.node-version says 20"),
        (deep, Tool::Python, ".python-version says 3.11"),
        (deep, Tool::Go, "apps/web/deep/go.mod says 1.22"),
        (
            deep,
            Tool::Pnpm,
            "package.json (packageManager) says pnpm 10.15.0",
        ),
        ("", Tool::Node, ".nvmrc says 18"),
        ("old", Tool::Npm, "old/package-lock.json is npm's"),
    ] {
        assert_eq!(said(folder, tool).unwrap(), file);
    }
    assert_eq!(said("apps", Tool::Go), None, "nothing comes from below");
    assert_eq!(said("old", Tool::Pnpm), None, "a folder has one manager");
}

#[test]
fn files_of_one_folder_that_disagree_are_noted_with_both_names() {
    let notes = |files: &[(&str, &str)], tool| -> Vec<String> {
        let found = resolve(checkout(files).path());
        choice(&found, "", tool).unwrap().notes("")
    };
    let node = |nvmrc: &str, range: &str| {
        let package = format!(r#"{{"engines": {{"node": "{range}"}}}}"#);
        notes(&[(".nvmrc", nvmrc), ("package.json", &package)], Tool::Node)
    };
    assert_eq!(
        node("18", ">=20"),
        [".nvmrc says 18, package.json (engines.node) says >=20; the first counts"]
    );
    for (nvmrc, range) in [
        ("20", ">=20.10"),
        ("20.11.1", "^18 || ^20"),
        ("22", "*"),
        ("lts/iron", ">=22"),
        ("22.0.0-rc.1", ">=22.0.0-rc.1 <22.0.0"),
        ("22.0.0-rc.2", ">22.0.0-rc.1 <22.0.0-rc.3"),
        ("22.0.0", ">22.0.0-rc.1"),
        ("22", ">22.0.0-rc.1 <22.0.0-rc.3"),
        ("22.0.0-rc.1", ">=22"),
        // Only a prerelease meets both.
        ("22", "<22.0.0"),
        ("22", "<22.0.0-beta.1"),
    ] {
        assert_eq!(node(nvmrc, range), [""; 0], "{nvmrc} and {range}");
    }
    for (nvmrc, range) in [
        ("22.0.0-rc.3", ">=22.0.0-rc.1 <22.0.0-rc.3"),
        ("22.0.0", "<=22.0.0-rc.3"),
        ("22.0.0-rc.1", ">=22.0.0"),
        ("22.0.0", "<22.0.0"),
        ("22", "<21.0.0"),
    ] {
        assert_eq!(node(nvmrc, range).len(), 1, "{nvmrc} and {range}");
    }
    for (listed, range, disagree) in [
        ("22", "<22.0.0", 0),
        ("22.0.0", "<22.0.0", 1),
        ("22.0.0-rc.1", "<22.0.0", 0),
    ] {
        let listed = format!("nodejs {listed}\n");
        let package = format!(r#"{{"engines": {{"node": "{range}"}}}}"#);
        let files = [(".tool-versions", &*listed), ("package.json", &package)];
        let said = notes(&files, Tool::Node);
        assert_eq!(said.len(), disagree, "{listed} and {range}");
    }
    for (file, range, disagree) in [
        ("3.13", "<3.13.0rc1", 0),
        ("3.13.0rc2", ">=3.13.0rc1,!=3.13.0rc3", 0),
        ("3.13.0rc3", ">=3.13.0rc1,!=3.13.0rc3", 1),
        ("3.13.0rc10", "<3.13.0rc2", 1),
    ] {
        let project = format!("[project]\nrequires-python = \"{range}\"\n");
        let files = [(".python-version", file), ("pyproject.toml", &project)];
        let said = notes(&files, Tool::Python);
        assert_eq!(said.len(), disagree, "{file} and {range}");
    }
    let pins = [(".nvmrc", "22.0.0-rc.1"), (".node-version", "22.0.0-rc.2")];
    assert_eq!(
        notes(&pins, Tool::Node),
        [".nvmrc says 22.0.0-rc.1, .node-version says 22.0.0-rc.2; the first counts"]
    );
    assert_eq!(node("20.9.0", ">=20.10").len(), 1);
    for huge in ["4294967295", "18446744073709551615", "99999999999999999999"] {
        node(huge, &format!("^{huge}"));
    }
    let python = [
        (".python-version", "3.11"),
        (".tool-versions", "python 3.12.1"),
        (
            "pyproject.toml",
            "[project]\nrequires-python = \"!=3.11.*\"",
        ),
    ];
    assert_eq!(notes(&python, Tool::Python).len(), 2);
    let net10 = project("<TargetFramework>net10.0</TargetFramework>");
    let dotnet = [
        ("global.json", r#"{"sdk": {"version": "8.0.100"}}"#),
        ("A.csproj", net10.as_str()),
    ];
    assert_eq!(
        notes(&dotnet, Tool::Dotnet),
        ["global.json says 8.0.100, A.csproj (TargetFramework) says net10.0; the first counts"]
    );
    let net48 = project("<TargetFramework>net48</TargetFramework>");
    let framework = [dotnet[0], ("A.csproj", net48.as_str())];
    assert_eq!(notes(&framework, Tool::Dotnet), [""; 0], "it asks for none");
    let managers = r#"{"packageManager": "pnpm@10.15.0",
        "devEngines": {"packageManager": {"name": "npm", "version": "11"}}}"#;
    assert_eq!(
        notes(&[("package.json", managers)], Tool::Pnpm),
        ["package.json (packageManager) says pnpm 10.15.0, \
          package.json (devEngines.packageManager) says npm 11; the first counts"]
    );
    let rust = [
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"stable\""),
        ("Cargo.toml", "[package]\nrust-version = \"1.85\""),
    ];
    assert_eq!(notes(&rust, Tool::Rust), [""; 0]);
}

#[test]
fn a_package_manager_keeps_its_version_and_hash_but_never_an_address() {
    let ask = |text: &str, tool| {
        let found = resolve(checkout(&[("package.json", text)]).path());
        choice(&found, "", tool).unwrap().ask.clone()
    };
    let version = |ask: &Ask| match &ask.said {
        Said::Version(wanted) => wanted.version.clone(),
        said => panic!("{said:?}"),
    };
    let hashed = ask(
        r#"{"packageManager": "yarn@4.1.0+sha512.77d0ab"}"#,
        Tool::Yarn,
    );
    assert_eq!(version(&hashed), "4.1.0");
    assert_eq!(hashed.hash.as_deref(), Some("sha512.77d0ab"));
    assert_eq!(hashed.fits("4.1.0"), Some(true));
    let plain = ask(r#"{"packageManager": "npm@11.2.0"}"#, Tool::Npm);
    assert_eq!((version(&plain).as_str(), &plain.hash), ("11.2.0", &None));
    let address = r#"{"packageManager": "pnpm@https://example.com/pnpm.tgz"}"#;
    let address = ask(address, Tool::Pnpm);
    assert_eq!(address.said, Said::Address);
    assert_eq!(address.fits("10.0.0"), None);
    let tag = ask(r#"{"packageManager": "pnpm@latest"}"#, Tool::Pnpm);
    assert_eq!(tag.said, Said::Unknown("latest".into()));
}

#[test]
fn a_credential_in_a_package_managers_url_reaches_no_report() {
    for package in [
        r#"{"packageManager": "pnpm@https://me:s3cret@example.com/pnpm.tgz"}"#,
        r#"{"packageManager": "pnpm@https://example.com/pnpm.tgz?token=s3cret"}"#,
        r#"{"packageManager": "pnpm@https://example.com/pnpm.tgz+sha512.s3cret"}"#,
        r#"{"packageManager": "pnpm@s3cret@example.com"}"#,
        r#"{"devEngines": {"packageManager":
            {"name": "pnpm", "version": "https://me:s3cret@example.com/pnpm.tgz"}}}"#,
        r#"{"engines": {"pnpm": "https://example.com/pnpm.tgz?token=s3cret"}}"#,
    ] {
        let found = resolve(checkout(&[("package.json", package)]).path());
        let path = tempfile::tempdir().unwrap();
        let mut machine = crate::check_tools::Machine::new(path.path().as_os_str(), None);
        let lines = crate::check_tools::project_lines("app", &found, &mut machine);
        assert_eq!(lines.len(), 1, "{package}: it is reported");
        let report = format!("{found:?} {lines:?}");
        assert!(!report.contains("s3cret"), "{report}");
    }
    let url = r#"{"packageManager": "pnpm@https://me:s3cret@example.com/pnpm.tgz"}"#;
    assert_eq!(
        top(&[("package.json", url)], Tool::Pnpm).unwrap(),
        "package.json (packageManager) asks for pnpm from a URL, which isn't shown"
    );
}

#[test]
fn only_the_named_package_manager_is_asked_for() {
    for named in [
        r#""packageManager": "pnpm@10.15.0""#,
        r#""devEngines": {"packageManager": {"name": "pnpm", "version": "10.15.0"}}"#,
    ] {
        let package = format!(r#"{{{named}, "engines": {{"npm": ">=10", "pnpm": ">=9"}}}}"#);
        let found = resolve(checkout(&[("package.json", &package)]).path());
        let tools: Vec<Tool> = found.folders[0].tools.keys().copied().collect();
        assert_eq!(tools, [Tool::Pnpm], "{named}");
        let pnpm = choice(&found, "", Tool::Pnpm).unwrap();
        assert_eq!(pnpm.notes(""), [""; 0]);
    }
    // Without a name, each is asked for.
    let package = r#"{"engines": {"npm": ">=10", "pnpm": ">=9"}}"#;
    let found = resolve(checkout(&[("package.json", package)]).path());
    assert_eq!(found.folders[0].tools.len(), 2);
}

#[test]
fn dotnet_reads_a_commented_global_json_and_plain_target_frameworks() {
    let global = "\u{FEFF}{\n  // the SDK\n  \"sdk\": { /* ours */ \"version\": \"8.0.100\",\n  \
                  \"rollForward\": \"latestMinor\" },\n  \"a\": \"http://x/*y*/\"\n}";
    let found = resolve(checkout(&[("global.json", global)]).path());
    let sdk = &choice(&found, "", Tool::Dotnet).unwrap().ask;
    let Said::Version(wanted) = &sdk.said else {
        panic!("{sdk:?}");
    };
    assert_eq!(wanted.roll_forward.as_deref(), Some("latestMinor"));
    assert_eq!(sdk.fits("8.1.300"), Some(true));
    assert_eq!(sdk.fits("9.0.100"), Some(false));
    assert!(without_comments(global).contains("http://x/*y*/"));

    let two = project(
        "<!-- <TargetFramework>net6.0</TargetFramework> -->\
         <TargetFrameworks Condition=\"'$(A)' == ''\">net8.0; net10.0-windows</TargetFrameworks>\
         <TargetFrameworkVersion>v4.8</TargetFrameworkVersion>",
    );
    let found = resolve(checkout(&[("A.csproj", &two)]).path());
    let ask = &choice(&found, "", Tool::Dotnet).unwrap().ask;
    assert_eq!(
        ask.to_string(),
        "A.csproj (TargetFrameworks) says net8.0;net10.0-windows"
    );
    assert_eq!(ask.fits("8.0.100"), Some(false), "the highest one counts");
    assert_eq!(ask.fits("10.0.100"), Some(true));

    let net8 = project("<TargetFramework>net8.0</TargetFramework>");
    let net9 = project("<TargetFramework>net9.0</TargetFramework>");
    assert_eq!(
        top(&[("A.csproj", &net8), ("B.csproj", &net9)], Tool::Dotnet).unwrap(),
        "B.csproj (TargetFramework) says net9.0",
        "only what that file says itself"
    );
    let unknown = project("<TargetFramework>$(Framework)</TargetFramework>");
    let files = [("A.csproj", &*unknown), ("Directory.Build.props", &net8)];
    let found = resolve(checkout(&files).path());
    let ask = &choice(&found, "", Tool::Dotnet).unwrap().ask;
    assert_eq!(ask.said, Said::Unknown("$(Framework)".into()), "no guess");
    assert_eq!(ask.fits("8.0.100"), None);
}

#[test]
fn broken_and_oversized_files_are_named_and_the_other_folders_still_resolve() {
    let huge = "2".repeat(10 * 1024 * 1024);
    let nested = format!("a = {}", "[".repeat(100_000));
    let app = checkout(&[
        ("json/package.json", r#"{"engines": {"node": "20""#),
        (
            "toml/pyproject.toml",
            "[project]\nrequires-python = \">=3.11\nname = \"a\"\n",
        ),
        ("open/mise.toml", "[tools]\nnode = \"20\"\n[tools\n"),
        ("nested/mise.toml", &nested),
        ("huge/.nvmrc", &huge),
        ("huge/.python-version", "3.12\n"),
        ("shown/.nvmrc", "20\u{1b}[2J\n"),
        ("turned\u{202e}/.nvmrc", "20\n"),
        ("web/.nvmrc", "20\n"),
    ]);
    let found = resolve(app.path());
    assert_eq!(
        passed(&found),
        [
            "turned\\u{202e} can't be read: its name has characters that can't be shown",
            "huge/.nvmrc is larger than 256 KiB and wasn't read",
            "json/package.json can't be read: it isn't valid JSON",
            "nested/mise.toml can't be read: it isn't valid TOML",
            "open/mise.toml can't be read: it isn't valid TOML",
            "shown/.nvmrc can't be read: its .nvmrc is no version",
            "toml/pyproject.toml can't be read: it isn't valid TOML",
        ]
    );
    assert_eq!(
        asked(&found, "web", Tool::Node).unwrap(),
        "web/.nvmrc says 20"
    );
    assert_eq!(
        asked(&found, "huge", Tool::Python).unwrap(),
        "huge/.python-version says 3.12"
    );
    for (folder, tool) in [
        ("toml", Tool::Python),
        ("open", Tool::Node),
        ("huge", Tool::Node),
    ] {
        assert_eq!(asked(&found, folder, tool), None, "{folder}");
    }
}

#[test]
fn java_8_and_1_8_are_the_same_version() {
    let java = |file: &str, listed: &str| {
        let listed = format!("java {listed}\n");
        let files = [(".java-version", file), (".tool-versions", &*listed)];
        let found = resolve(checkout(&files).path());
        choice(&found, "", Tool::Java).unwrap().clone()
    };
    for (file, listed) in [("8", "1.8"), ("1.8", "8"), ("1.8", "8.0.392")] {
        let java = java(file, listed);
        assert_eq!(java.notes(""), [""; 0], "{file} and {listed}");
        assert_eq!(java.ask.fits("1.8.0_392"), Some(true), "{file}");
        assert_eq!(java.ask.fits("17.0.2"), Some(false), "{file}");
    }
    assert_eq!(
        java("1.8", "17").notes(""),
        [".java-version says 1.8, .tool-versions says 17; the first counts"],
        "as the file says it"
    );
    for (file, have, fits) in [
        ("1.8.0_392", "1.8.0_392", true),
        ("1.8.0_392", "1.8.0_402", false),
        ("1.8.0_392-b08", "1.8.0_392", true),
        ("8.0.392", "1.8.0_392", true),
    ] {
        let java = java(file, "8");
        assert_eq!(java.ask.fits(have), Some(fits), "{file} and {have}");
    }
    assert_eq!(
        java("1.8.0_392", "1.8.0_402").notes(""),
        [".java-version says 1.8.0_392, .tool-versions says 1.8.0_402; the first counts"]
    );
}

#[test]
fn a_global_json_with_a_comment_that_doesnt_end_is_broken() {
    let sdk = r#"{"sdk": {"version": "8.0.100"}}"#;
    for end in ["/* ours", "/*/", "/* a */ /*"] {
        let found = resolve(checkout(&[("global.json", &format!("{sdk} {end}"))]).path());
        assert_eq!(asked(&found, "", Tool::Dotnet), None, "{end}");
        let broken = "global.json can't be read: it isn't valid JSON";
        assert_eq!(passed(&found), [broken], "{end}");
    }
}

#[test]
fn a_toml_file_its_own_tool_would_refuse_gives_no_version() {
    let python = "[project]\nrequires-python = '>=3.11'\n";
    for more in [
        "requires-python = '>=3.12'",
        "x = invalid",
        "x = 1.2.3",
        "x = 01",
        "x = 2025-02-30",
        "x =",
        "x = 1 y = 2",
        "x = 'a' 'b'",
        "x = [1 2]",
        "x = {a = 1, a = 2}",
        r#"x = "\q""#,
        r#"x = "\uD800""#,
        r#"x = "\u+123""#,
        r#"x = """a"#,
        "x.a = 1\nx = 2",
        "x = {}\nx.a = 1",
        "x = {}\n[project.x]",
        "x.a = 1\n[project.x]",
        "x = []\n[[project.x]]",
        "[project]",
        "[[project]]",
        "[a.b]\n[a]\nb.c = 1",
        "[a]\n[a]",
        "[]",
        "[a] b = 1",
    ] {
        let text = format!("{python}{more}\n");
        let found = resolve(checkout(&[("pyproject.toml", &text)]).path());
        assert_eq!(asked(&found, "", Tool::Python), None, "{more}");
        let broken = "pyproject.toml can't be read: it isn't valid TOML";
        assert_eq!(passed(&found), [broken], "{more}");
    }
    for more in [
        "x = [1, +2.5e-3, 0xFF, 1_000, -inf, true, [], {}, ] # all",
        "x = [2025-02-28, 2025-02-28 07:32:00, 2025-02-28T07:32:00.5-07:00, 07:32]",
        "x = {a.b = 1, a.c = 'no\\escape'}\r\n\"a b\".'c' = 2",
        "x = \"\"\"\n a \\\n  \"\"b\"\"\"\"\"",
        "x.a = 1\nx.b = 2\n[project.x.c]",
        "[a.b]\n[a]\nc = 1\n[a.d]",
        "[[a]]\nb = 1\n[a.c]\n[[a]]\nb = 1\n[a.c]",
    ] {
        let text = format!("{python}{more}");
        let found = resolve(checkout(&[("pyproject.toml", &text)]).path());
        assert_eq!(passed(&found), [""; 0], "{more}");
        let said = "pyproject.toml (requires-python) says >=3.11";
        assert_eq!(asked(&found, "", Tool::Python).unwrap(), said, "{more}");
    }
}

#[test]
fn a_list_gives_a_version_only_in_a_mise_file() {
    for (file, text, tool) in [
        (
            "pyproject.toml",
            "[project]\nrequires-python = ['>=3.11']\n",
            Tool::Python,
        ),
        (
            "pyproject.toml",
            "[[project]]\nrequires-python = '>=3.11'\n",
            Tool::Python,
        ),
        (
            "rust-toolchain.toml",
            "[toolchain]\nchannel = ['1.90']\n",
            Tool::Rust,
        ),
        (
            "Cargo.toml",
            "[package]\nrust-version = ['1.85']\n",
            Tool::Rust,
        ),
    ] {
        assert_eq!(top(&[(file, text)], tool), None, "{text}");
    }
    for text in [
        "[tools]\nnode = ['20', '18']\n",
        "[tools]\nnode = [{version = '20'}, {version = '18'}]\n",
        "[[tools.node]]\nversion = '20'\n",
    ] {
        let said = top(&[("mise.toml", text)], Tool::Node);
        assert_eq!(said.as_deref(), Some("mise.toml says 20"), "{text}");
    }
}

#[test]
fn an_escape_in_a_toml_string_is_read() {
    for node in [
        r#"node = "\u0032\u0030""#,
        r#"node = "\U000000320""#,
        r#""n\u006Fde" = "20""#,
        "node = \"\"\"\\\n  2\\\n  0\"\"\"",
    ] {
        let mise = format!("[tools]\n{node}\n");
        let said = top(&[("mise.toml", &mise)], Tool::Node);
        assert_eq!(said.as_deref(), Some("mise.toml says 20"), "{node}");
    }
    let plain = r"tools.node = '\u0032\u0030'";
    assert_eq!(top(&[("mise.toml", plain)], Tool::Node), None);
}

#[test]
fn a_mise_file_gives_plain_versions_and_nothing_in_it_runs() {
    let app = tempfile::tempdir().unwrap();
    let ran = app.path().join("ran");
    let run = format!("echo ran > \"{}\"", ran.display());
    let mise = format!(
        r#"
[env]
NODE = "{{{{ exec(command='node') }}}}"
_.source = "./env.sh"

[tools]
node = "{{{{ env.NODE }}}}"
java = "https://example.com/jdk.zip"
"npm:pnpm" = "9"
python = "3.12"

[plugins]
node = "https://example.com/node.git"

[hooks]
enter = '''{run}'''

[tasks.build]
run = ['''{run}''']
"#
    );
    write(app.path(), "mise.toml", &mise);
    write(
        app.path(),
        ".tool-versions",
        "nodejs ref:main\njava path:/opt/jdk\n",
    );
    write(app.path(), "web/.nvmrc", "20\n");
    let found = resolve(app.path());
    assert_eq!(passed(&found), [""; 0]);
    let tools: Vec<Tool> = found.folders[0].tools.keys().copied().collect();
    assert_eq!(tools, [Tool::Python]);
    assert_eq!(
        asked(&found, "", Tool::Python).unwrap(),
        "mise.toml says 3.12"
    );
    assert_eq!(
        asked(&found, "web", Tool::Node).unwrap(),
        "web/.nvmrc says 20"
    );
    assert!(!ran.exists());
}

/// Makes `link` lead to the folder `target`: a junction on Windows, which needs no rights.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(windows)]
    crate::work_drive::copy::junction(target, link).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn links_are_never_followed_out_of_the_checkout() {
    let outside = checkout(&[(".nvmrc", "16\n"), ("package.json", "{}")]);
    let app = checkout(&[("web/package.json", "{}")]);
    link_folder(outside.path(), &app.path().join("linked"));
    link_folder(outside.path(), &app.path().join("web").join(".nvmrc"));
    let found = resolve(app.path());
    assert_eq!(names(&found), ["web"]);
    assert_eq!(asked(&found, "web", Tool::Node), None);
    assert_eq!(passed(&found), ["web/.nvmrc is a link and wasn't followed"]);

    #[cfg(unix)]
    {
        let app = checkout(&[("package.json", "{}")]);
        std::os::unix::fs::symlink(outside.path().join(".nvmrc"), app.path().join(".nvmrc"))
            .unwrap();
        let found = resolve(app.path());
        assert_eq!(asked(&found, "", Tool::Node), None);
        assert_eq!(passed(&found), [".nvmrc is a link and wasn't followed"]);
    }
}

#[test]
fn a_folder_replaced_by_a_link_while_it_is_searched_leads_nowhere() {
    let outside = checkout(&[
        (".nvmrc", "16\n"),
        ("package.json", "{}"),
        ("deep/.nvmrc", "16\n"),
        ("deep/package.json", "{}"),
    ]);
    // What `app` asks for when `web` is replaced once `when` is listed.
    let replaced = |when: &str| {
        let app = checkout(&[
            ("web/.nvmrc", "20\n"),
            ("web/package.json", "{}"),
            ("web/deep/.nvmrc", "22\n"),
        ]);
        let web = app.path().join("web");
        let mut times = 0;
        let found = search(app.path(), |listed| {
            if listed == when {
                std::fs::rename(&web, app.path().join("moved")).unwrap();
                link_folder(outside.path(), &web);
                times += 1;
            }
        });
        assert_eq!(times, 1);
        found
    };

    // Seen in the top folder, and not opened yet.
    let found = replaced("");
    assert_eq!(names(&found), [""; 0]);
    assert_eq!(passed(&found), ["web is a link and wasn't followed"]);

    // Open already: its files are still its own, and what is below it isn't reached by the link.
    let found = replaced("web");
    assert_eq!(names(&found), ["web"]);
    assert_eq!(
        asked(&found, "web", Tool::Node).unwrap(),
        "web/.nvmrc says 20"
    );
    assert_eq!(passed(&found), ["web/deep is a link and wasn't followed"]);
}

#[test]
fn folders_of_packages_and_what_git_ignores_are_passed_over() {
    let app = checkout(&[
        ("package.json", "{}"),
        ("node_modules/a/package.json", "{}"),
        (".venv/pyproject.toml", ""),
        ("target/package/Cargo.toml", ""),
        ("web/vendor/go.mod", ""),
        (".git/info/exclude", "/mine\n"),
        ("mine/package.json", "{}"),
        (
            ".gitignore",
            "# built\n/dist/\n*.tmp\n[Bb]in/\ngen/**/out\n!keep.tmp\n.nvmrc\n",
        ),
        ("dist/package.json", "{}"),
        ("web/dist/package.json", "{}"),
        ("a.tmp/package.json", "{}"),
        ("keep.tmp/package.json", "{}"),
        ("web/Bin/package.json", "{}"),
        ("gen/a/b/out/package.json", "{}"),
        ("gen/out/package.json", "{}"),
        ("gen/in/package.json", "{}"),
        (".nvmrc", "18\n"),
        ("web/.gitignore", "!.nvmrc\n/local\n"),
        ("web/.nvmrc", "20\n"),
        ("web/local/package.json", "{}"),
        ("local/package.json", "{}"),
    ]);
    let found = resolve(app.path());
    assert_eq!(
        names(&found),
        ["", "keep.tmp", "local", "web", "gen/in", "web/dist"]
    );
    assert_eq!(passed(&found), [""; 0]);
    assert_eq!(asked(&found, "", Tool::Node), None, "its .nvmrc is ignored");
    assert_eq!(
        asked(&found, "web", Tool::Node).unwrap(),
        "web/.nvmrc says 20"
    );

    for (rule, path, expected) in [
        ("a[!b-d]c", "x/aec", true),
        ("a[!b-d]c", "acc", false),
        ("a[z-a]c", "abc", false),
        ("a[]]c", "a]c", true),
        ("a[b", "a[b", false),
        ("build[[:digit:]]", "x/build1", true),
        ("build[[:digit:]]", "buildx", false),
        ("a[![:digit:]_]c", "abc", true),
        ("a[![:digit:]_]c", "a1c", false),
        ("a[[:upper:]b-d]c", "acc", true),
        ("a[[:digit:]-z]c", "a-c", true),
        ("a[[:digit:]-z]c", "abc", false),
        ("a[[:]c", "a:c", true),
        ("a[[:punct:]]c", "a/c", false),
        ("a[[:word:]]c", "abc", false),
        ("a[\\]]c", "a]c", true),
        ("a.c", "abc", false),
        ("a/*", "a/b", true),
        ("a/*", "a/b/c", false),
        ("a/**", "a/b/c", true),
        ("\\#a", "#a", true),
        ("a\\ ", "a ", true),
        ("a  ", "a", true),
        ("a/", "a", false),
        ("**/a/b", "x/y/a/b", true),
    ] {
        let says = Ignore::of("", rule).unwrap().says(path, false);
        assert_eq!(says == Some(true), expected, "{rule} and {path}");
    }
}

#[test]
fn past_a_limit_it_says_so_and_keeps_what_it_found() {
    let eighth = "1/2/3/4/5/6/7/8";
    let deep = checkout(&[
        (".nvmrc", "20\n"),
        (&format!("{eighth}/package.json"), "{}"),
        (&format!("{eighth}/9/package.json"), "{}"),
    ]);
    let found = resolve(deep.path());
    assert_eq!(names(&found), ["", eighth]);
    assert_eq!(asked(&found, eighth, Tool::Node).unwrap(), ".nvmrc says 20");
    let too_deep = PassedOver {
        path: format!("{eighth}/9"),
        why: Why::TooDeep,
    };
    assert_eq!(found.passed_over, [too_deep]);

    let many = tempfile::tempdir().unwrap();
    for n in 0..MAX_FOLDERS {
        write(many.path(), &format!("p{n:03}/.nvmrc"), "20\n");
    }
    let found = resolve(many.path());
    assert_eq!(
        (found.folders.len(), found.passed_over.len()),
        (MAX_FOLDERS, 0)
    );
    write(many.path(), "q/.nvmrc", "20\n");
    let found = resolve(many.path());
    assert_eq!(found.folders.len(), MAX_FOLDERS);
    assert_eq!(
        passed(&found),
        ["over 200 project folders: q and those after it weren't looked at"]
    );

    let just = format!("20{}", "\n".repeat(256 * 1024 - 2));
    assert_eq!(
        top(&[(".nvmrc", &just)], Tool::Node).unwrap(),
        ".nvmrc says 20"
    );
    assert_eq!(top(&[(".nvmrc", &format!("{just}\n"))], Tool::Node), None);
}

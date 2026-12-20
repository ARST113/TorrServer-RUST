//! The release workflow's helper scripts (.github/scripts): the version and
//! Android versionCode every artefact carries, the binary-size gate, and the
//! nightly perf gate.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script(name: &str, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new("bash");
    command
        .arg(root().join(".github/scripts").join(name))
        .args(args)
        .env_remove("GITHUB_STEP_SUMMARY")
        .env_remove("SIZE_GATE_PERCENT");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `version.sh` on a manifest with this workspace version: (version, code).
fn versions_of(version: &str) -> Option<(String, u64)> {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        format!("[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nversion = \"{version}\"\n"),
    )
    .unwrap();
    let out = script("version.sh", &[manifest.to_str().unwrap()], &[]);
    out.status.success().then(|| parse_versions(&stdout(&out)))
}

fn parse_versions(text: &str) -> (String, u64) {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {key} in {text:?}"))
            .to_owned()
    };
    (
        field("version"),
        field("android_version_code").parse().unwrap(),
    )
}

#[test]
fn upgrade_uses_the_previous_stable_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stable");
    let previous = |tag: &str| script("previous-release.sh", &[tag, path.to_str().unwrap()], &[]);
    assert!(
        !previous("v1.1.0").status.success(),
        "missing input must fail"
    );
    std::fs::write(
        &path,
        "v1.9.9\nv1.0.0\nv1.0.1\nv1.1.0\nv1.10.0\nv1.2.0-rc.2",
    )
    .unwrap();
    for (tag, expected) in [
        ("v1.0.0", ""),
        ("v1.1.0", "v1.0.1"),
        ("v1.1.0-rc.2", "v1.0.1"),
        ("v1.3.0", "v1.1.0"),
        ("v1.10.0", "v1.9.9"),
    ] {
        let out = previous(tag);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stdout(&out).trim(), expected, "{tag}");
    }
}

#[test]
fn version_script_reads_the_workspace_version() {
    let out = script("version.sh", &[], &[]);
    assert!(out.status.success(), "{out:?}");
    let (version, code) = parse_versions(&stdout(&out));
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    // The AndroidManifest carries no version of its own: build.sh injects this
    // code and name, so the workspace version is the only one to bump.
    assert_eq!(versions_of(&version).unwrap().1, code);
}

#[test]
fn android_version_codes_increase_with_every_release() {
    let ordered = [
        "0.1.0",
        "0.1.1",
        "0.2.0-rc.1",
        "0.2.0-rc.2",
        "0.2.0",
        "0.10.0",
        "1.0.0-rc.1",
        "1.0.0",
        "1.0.99",
        "1.999.0",
        "2.0.0",
        "209.999.99",
    ];
    let codes: Vec<u64> = ordered
        .iter()
        .map(|v| versions_of(v).unwrap_or_else(|| panic!("{v} rejected")).1)
        .collect();
    assert_eq!(codes[0], 10_099);
    assert!(codes.windows(2).all(|w| w[0] < w[1]), "{codes:?}");
    // Play's ceiling.
    assert!(*codes.last().unwrap() <= 2_100_000_000);
    for unsupported in [
        "1.2",
        "01.2.3",
        "1.2.3-beta.1",
        "1.2.3-rc.0",
        "1.2.3-rc.99",
        "1.1000.0",
        "1.0.100",
        "210.0.0",
    ] {
        assert!(versions_of(unsupported).is_none(), "{unsupported} accepted");
    }
}

fn gate(dir: &Path, bytes: usize, baseline: &str, envs: &[(&str, &str)]) -> Output {
    let file = dir.join("seedpipe");
    std::fs::write(&file, vec![0u8; bytes]).unwrap();
    let base = dir.join("size-baseline");
    std::fs::write(&base, baseline).unwrap();
    script(
        "size-gate.sh",
        &[
            "x86_64-unknown-linux-musl",
            file.to_str().unwrap(),
            base.to_str().unwrap(),
        ],
        envs,
    )
}

#[test]
fn size_gate_fails_on_growth_over_the_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let baseline = "# comment\naarch64-linux-android 5\nx86_64-unknown-linux-musl 1000\n";
    assert!(gate(dir.path(), 1000, baseline, &[]).status.success());
    assert!(
        gate(dir.path(), 1100, baseline, &[]).status.success(),
        "10% is allowed"
    );
    let over = gate(dir.path(), 1101, baseline, &[]);
    assert!(!over.status.success());
    assert!(
        stdout(&over).contains("::error::x86_64-unknown-linux-musl grew to 1101 bytes"),
        "{over:?}"
    );
    assert!(
        gate(dir.path(), 1101, baseline, &[("SIZE_GATE_PERCENT", "12")])
            .status
            .success()
    );
    let shrunk = gate(dir.path(), 899, baseline, &[]);
    assert!(shrunk.status.success());
    assert!(stdout(&shrunk).contains("::notice::"), "{shrunk:?}");

    let summary = dir.path().join("summary.md");
    let summary_env = [("GITHUB_STEP_SUMMARY", summary.to_str().unwrap())];
    assert!(
        !gate(dir.path(), 2000, baseline, &summary_env)
            .status
            .success()
    );
    assert!(
        gate(dir.path(), 1000, baseline, &summary_env)
            .status
            .success()
    );
    let table = std::fs::read_to_string(&summary).unwrap();
    assert_eq!(table.matches("| Artefact |").count(), 1, "{table}");
    assert!(table.contains("over the +10% limit"), "{table}");
}

#[test]
fn size_gate_warns_without_a_baseline_and_records_one() {
    let dir = tempfile::tempdir().unwrap();
    let missing = gate(dir.path(), 1234, "aarch64-linux-android 5\n", &[]);
    assert!(missing.status.success(), "{missing:?}");
    assert!(
        stdout(&missing).contains("Add \"x86_64-unknown-linux-musl 1234\""),
        "{missing:?}"
    );
    assert!(
        !gate(dir.path(), 10, "x86_64-unknown-linux-musl 1MB\n", &[])
            .status
            .success()
    );

    let file = dir.path().join("seedpipe");
    let base = dir.path().join("size-baseline");
    std::fs::write(
        &base,
        "# sizes\naarch64-linux-android 5\nx86_64-unknown-linux-musl 1\n",
    )
    .unwrap();
    let record = |bytes: usize| {
        std::fs::write(&file, vec![0u8; bytes]).unwrap();
        let out = script(
            "size-gate.sh",
            &[
                "--record",
                "x86_64-unknown-linux-musl",
                file.to_str().unwrap(),
                base.to_str().unwrap(),
            ],
            &[],
        );
        assert!(out.status.success(), "{out:?}");
    };
    record(4321);
    assert_eq!(
        std::fs::read_to_string(&base).unwrap(),
        "# sizes\naarch64-linux-android 5\nx86_64-unknown-linux-musl 4321\n"
    );
    std::fs::write(&base, "# sizes\n").unwrap();
    record(77);
    assert_eq!(
        std::fs::read_to_string(&base).unwrap(),
        "# sizes\nx86_64-unknown-linux-musl 77\n"
    );
}

#[test]
fn size_gate_with_require_fails_without_a_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("seedpipe");
    std::fs::write(&file, vec![0u8; 1234]).unwrap();
    let base = dir.path().join("size-baseline");
    let check = |baseline: &str| {
        std::fs::write(&base, baseline).unwrap();
        script(
            "size-gate.sh",
            &[
                "--require",
                "x86_64-unknown-linux-musl",
                file.to_str().unwrap(),
                base.to_str().unwrap(),
            ],
            &[],
        )
    };
    let missing = check("aarch64-linux-android 5\n");
    assert!(!missing.status.success(), "{missing:?}");
    assert!(
        stdout(&missing).contains("Add \"x86_64-unknown-linux-musl 1234\""),
        "{missing:?}"
    );
    assert!(check("x86_64-unknown-linux-musl 1234\n").status.success());
    assert!(!check("x86_64-unknown-linux-musl 1000\n").status.success());
}

/// The pull-request gate is required, and every release archive and the
/// image carry the license and the notices Apache-2.0 asks to keep.
#[test]
fn release_workflow_ships_the_license_and_requires_the_size_gate() {
    let ci = std::fs::read_to_string(root().join(".github/workflows/ci.yml")).unwrap();
    assert!(
        ci.contains("size-gate.sh --require seedpipe/x86_64-unknown-linux-musl"),
        "ci.yml's size job must fail without a baseline"
    );

    // The root LICENSE is the Apache-2.0 text, the same file the vendored
    // crate ships, and the root NOTICE carries the vendored crate's notice.
    let license = std::fs::read_to_string(root().join("LICENSE")).unwrap();
    let vendored_license =
        std::fs::read_to_string(root().join("vendor/librqbit-bencode/LICENSE")).unwrap();
    assert_eq!(
        license, vendored_license,
        "LICENSE must be the Apache-2.0 text"
    );
    let notice = std::fs::read_to_string(root().join("NOTICE")).unwrap();
    let vendored = std::fs::read_to_string(root().join("vendor/librqbit-bencode/NOTICE")).unwrap();
    assert!(
        notice.contains(vendored.trim()),
        "NOTICE must carry vendor/librqbit-bencode/NOTICE"
    );
    let release = std::fs::read_to_string(root().join(".github/workflows/release.yml")).unwrap();
    let archives = release.matches(r#"README.md "dist/$dir/""#).count()
        + release.matches("'README.md',").count();
    assert_eq!(archives, 4, "linux, macos, windows and android packages");
    // Each archive carries the license, the notices and the third-party
    // notices, generated once by the licenses job every packaging job waits for.
    assert_eq!(
        release
            .matches(r#"cp LICENSE NOTICE THIRD-PARTY-LICENSES.txt "dist/$dir/""#)
            .count()
            + release
                .matches("'README.md', 'LICENSE', 'NOTICE', 'THIRD-PARTY-LICENSES.txt' $dir")
                .count(),
        archives
    );
    assert!(release.contains("bash .github/scripts/third-party-licenses.sh"));
    assert_eq!(
        release.matches("needs: [meta, licenses]").count(),
        5,
        "linux, macos, windows, android and tv need the licenses job"
    );
    assert_eq!(
        release.matches("name: third-party-licenses").count(),
        6,
        "uploaded once, downloaded by the five packaging jobs"
    );
    // The TV APK must carry all three as assets.
    assert!(release.contains("for asset in LICENSE NOTICE THIRD-PARTY-LICENSES.txt; do"));
    let dockerfile = std::fs::read_to_string(root().join("Dockerfile")).unwrap();
    assert!(
        dockerfile
            .contains("COPY LICENSE NOTICE THIRD-PARTY-LICENSES.txt /usr/share/doc/seedpipe/"),
        "{dockerfile}"
    );
    let formula =
        std::fs::read_to_string(root().join("packaging/homebrew/seedpipe.rb.in")).unwrap();
    assert!(
        formula.contains(
            r#"doc.install "README.md", "LICENSE", "NOTICE", "THIRD-PARTY-LICENSES.txt""#
        ),
        "{formula}"
    );
    // CI generates the notices too, so an unaccepted license fails a push.
    assert!(ci.contains("bash .github/scripts/third-party-licenses.sh"));
}

/// The quoted strings of the TOML array that starts with `key = [`.
fn toml_list(text: &str, key: &str) -> Vec<String> {
    let start = text
        .find(&format!("\n{key} = ["))
        .unwrap_or_else(|| panic!("no {key} list"));
    let body = &text[start..];
    let body = &body[..body.find(']').unwrap()];
    body.lines()
        .filter_map(|line| {
            let line = line.split('#').next()?.trim();
            Some(line.strip_prefix('"')?.split('"').next()?.to_owned())
        })
        .collect()
}

/// cargo-about accepts exactly the licenses cargo-deny allows, and the one
/// exception (option-ext's MPL-2.0) in both.
#[test]
fn about_accepts_what_deny_allows() {
    let deny = std::fs::read_to_string(root().join("deny.toml")).unwrap();
    let about = std::fs::read_to_string(root().join("about.toml")).unwrap();
    let allowed = toml_list(&deny, "allow");
    assert!(allowed.contains(&"MIT".to_owned()), "{allowed:?}");
    assert_eq!(toml_list(&about, "accepted"), allowed);
    assert!(deny.contains(r#"{ allow = ["MPL-2.0"], crate = "option-ext" }"#));
    assert!(about.contains("[option-ext]\naccepted = [\"MPL-2.0\"]"));
}

/// oci-context.sh puts the third-party notices next to LICENSE and NOTICE,
/// and refuses to lay out an image without them.
#[test]
fn oci_context_carries_the_third_party_notices() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("seedpipe");
    std::fs::write(&binary, b"binary").unwrap();
    let notices = dir.path().join("notices.txt");
    std::fs::write(&notices, b"third-party notices").unwrap();
    let out = dir.path().join("oci");
    let pair = format!("amd64={}", binary.display());
    let args = [out.to_str().unwrap(), pair.as_str()];

    let missing = dir.path().join("missing.txt");
    let refused = script(
        "oci-context.sh",
        &args,
        &[("SEEDPIPE_THIRD_PARTY", missing.to_str().unwrap())],
    );
    assert!(!refused.status.success(), "{refused:?}");

    let made = script(
        "oci-context.sh",
        &args,
        &[("SEEDPIPE_THIRD_PARTY", notices.to_str().unwrap())],
    );
    assert!(made.status.success(), "{made:?}");
    for file in ["LICENSE", "NOTICE", "amd64/seedpipe"] {
        assert!(out.join(file).is_file(), "{file}");
    }
    assert_eq!(
        std::fs::read(out.join("THIRD-PARTY-LICENSES.txt")).unwrap(),
        b"third-party notices"
    );
}

#[test]
fn hls_desktop_archives_are_built_and_included_in_release_checksums() {
    let release = std::fs::read_to_string(root().join(".github/workflows/release.yml")).unwrap();
    let worker =
        std::fs::read_to_string(root().join(".github/actions/build-hls-worker/action.yml"))
            .unwrap();
    assert_eq!(
        release
            .matches("uses: ./.github/actions/build-hls-worker")
            .count(),
        3
    );
    assert!(release.contains(
        "needs: [meta, linux, macos, windows, android, tv, hls-linux, browser-extension]"
    ));
    assert!(release.contains("name: macos-universal-hls"));
    assert!(release.contains(r#""dist/$name-hls.tar.gz""#));
    assert!(release.contains(r#""$hlsDir.zip""#));
    assert_eq!(worker.matches("--check").count(), 3);
}

/// The browser extension is packed by a release and reaches SHA256SUMS.
#[test]
fn the_browser_extension_is_in_the_release_checksums() {
    let release = std::fs::read_to_string(root().join(".github/workflows/release.yml")).unwrap();
    assert!(release.contains("run: integrations/browser/pack.sh dist"));
    let sums = release.split("\n  sums:\n").nth(1).unwrap();
    let needs = sums.lines().find(|line| line.contains("needs:")).unwrap();
    assert!(needs.contains("browser-extension"), "{needs}");
}

#[test]
fn package_manifests_render_from_the_release_sums() {
    let dir = tempfile::tempdir().unwrap();
    let hash = |n: u8| format!("{n:x}").repeat(64);
    let mut sums = String::new();
    for (n, name) in [
        "macos-universal.tar.gz",
        "linux-x86_64.tar.gz",
        "linux-aarch64.tar.gz",
        "windows-x86_64.zip",
        "windows-arm64.zip",
        "macos-universal-hls.tar.gz",
        "linux-x86_64-hls.tar.gz",
        "linux-aarch64-hls.tar.gz",
        "windows-x86_64-hls.zip",
        "windows-arm64-hls.zip",
    ]
    .iter()
    .enumerate()
    {
        sums.push_str(&format!("{}  seedpipe-1.2.3-{name}\n", hash(n as u8 + 1)));
    }
    let sums_file = dir.path().join("SHA256SUMS");
    std::fs::write(&sums_file, &sums).unwrap();
    let out = dir.path().join("out");
    let render = || {
        script(
            "render-packaging.sh",
            &[
                "1.2.3",
                sums_file.to_str().unwrap(),
                "https://github.com/example/seedpipe/",
                out.to_str().unwrap(),
            ],
            &[],
        )
    };
    let rendered = render();
    assert!(rendered.status.success(), "{rendered:?}");

    let scoop: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("seedpipe.json")).unwrap()).unwrap();
    assert_eq!(scoop["version"], "1.2.3");
    let windows = &scoop["architecture"]["64bit"];
    assert_eq!(
        windows["url"],
        "https://github.com/example/seedpipe/releases/download/v1.2.3/seedpipe-1.2.3-windows-x86_64.zip"
    );
    assert_eq!(windows["hash"], hash(4));
    assert_eq!(windows["extract_dir"], "seedpipe-1.2.3-windows-x86_64");
    let arm64 = &scoop["architecture"]["arm64"];
    assert_eq!(
        arm64["url"],
        "https://github.com/example/seedpipe/releases/download/v1.2.3/seedpipe-1.2.3-windows-arm64.zip"
    );
    assert_eq!(arm64["hash"], hash(5));
    assert_eq!(arm64["extract_dir"], "seedpipe-1.2.3-windows-arm64");

    let formula = std::fs::read_to_string(out.join("seedpipe.rb")).unwrap();
    assert!(formula.contains("version \"1.2.3\""), "{formula}");
    assert!(
        formula.contains(
            "url \"https://github.com/example/seedpipe/releases/download/v1.2.3/seedpipe-1.2.3-macos-universal.tar.gz\""
        ),
        "{formula}"
    );
    for n in 1..=3 {
        assert!(
            formula.contains(&format!("sha256 \"{}\"", hash(n))),
            "{formula}"
        );
    }
    assert!(!formula.contains('@'), "{formula}");

    let hls_formula = std::fs::read_to_string(out.join("seedpipe-hls.rb")).unwrap();
    assert!(hls_formula.contains("class SeedpipeHls < Formula"));
    for (platform, checksum) in [
        ("macos-universal", 6),
        ("linux-x86_64", 7),
        ("linux-aarch64", 8),
    ] {
        assert!(hls_formula.contains(&format!("seedpipe-1.2.3-{platform}-hls.tar.gz")));
        assert!(hls_formula.contains(&hash(checksum)));
    }
    let hls_scoop: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("seedpipe-hls.json")).unwrap())
            .unwrap();
    assert_eq!(hls_scoop["depends"], "extras/gstreamer");
    for (arch, platform, checksum) in [("64bit", "x86_64", 9), ("arm64", "arm64", 10)] {
        let bundle = format!("windows-{platform}-hls");
        let archive = &hls_scoop["architecture"][arch];
        assert_eq!(
            archive["url"],
            format!(
                "https://github.com/example/seedpipe/releases/download/v1.2.3/seedpipe-1.2.3-{bundle}.zip"
            )
        );
        assert_eq!(archive["hash"], hash(checksum));
        assert_eq!(archive["extract_dir"], format!("seedpipe-1.2.3-{bundle}"));
        let autoupdate = &hls_scoop["autoupdate"]["architecture"][arch];
        assert_eq!(
            autoupdate["extract_dir"],
            format!("seedpipe-$version-{bundle}")
        );
        assert_eq!(
            autoupdate["url"],
            format!(
                "https://github.com/example/seedpipe/releases/download/v$version/seedpipe-$version-{bundle}.zip"
            )
        );
    }

    // A missing HLS archive blocks packaging before any manifests are written.
    std::fs::write(
        &sums_file,
        sums.lines().take(9).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();
    std::fs::remove_dir_all(&out).unwrap();
    let missing_hls = render();
    assert!(!missing_hls.status.success());
    assert!(
        String::from_utf8_lossy(&missing_hls.stderr)
            .contains("seedpipe-1.2.3-windows-arm64-hls.zip")
    );
    assert!(!out.exists());

    // A release missing an archive the templates name renders nothing.
    std::fs::write(
        &sums_file,
        sums.lines().take(3).collect::<Vec<_>>().join("\n"),
    )
    .unwrap();
    let missing = render();
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("seedpipe-1.2.3-windows-x86_64.zip"),
        "{missing:?}"
    );
}

/// Runs the perf gate on `current` against `baseline` (None: no such file);
/// also returns the history it wrote.
fn perf_gate(baseline: Option<&str>, current: &str) -> (Output, String) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("perf-baseline");
    if let Some(text) = baseline {
        std::fs::write(&base, text).unwrap();
    }
    let bench = dir.path().join("bench.tsv");
    let history = dir.path().join("history.tsv");
    std::fs::write(&bench, current).unwrap();
    let out = Command::new("python3")
        .arg(root().join(".github/scripts/perf-gate.py"))
        .args([&base, &bench, &history])
        .output()
        .unwrap();
    let rows = std::fs::read_to_string(&history).unwrap_or_default();
    (out, rows)
}

#[test]
fn perf_gate_fails_over_the_limit_and_records_every_run() {
    let baseline = "# comment\na.p50_ns\t100\n";
    // b has no baseline line: recorded, never gated.
    let (out, history) = perf_gate(Some(baseline), "a.p50_ns\t150\nb.p99_ns\t9999\n");
    assert!(out.status.success(), "1.5x is allowed: {out:?}");
    assert_eq!(history.lines().count(), 2, "{history}");

    let (out, history) = perf_gate(Some(baseline), "a.p50_ns\t151\nb.p99_ns\t9999\n");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        stdout(&out).contains("::error::perf-gate: a.p50_ns is 1.51x"),
        "{out:?}"
    );
    assert_eq!(history.lines().count(), 2, "a failed run is recorded too");
}

#[test]
fn perf_gate_never_passes_without_a_baseline_or_a_gated_metric() {
    let bad = [
        None,
        Some(""),
        Some("# only a comment\n"),
        Some("a.p50_ns 10\n"),
        Some("a.p50_ns\t0\n"),
    ];
    for baseline in bad {
        let (out, _) = perf_gate(baseline, "a.p50_ns\t10\n");
        assert_eq!(out.status.code(), Some(2), "{baseline:?}: {out:?}");
    }
    let (out, _) = perf_gate(Some("a.p50_ns\t10\nb.p50_ns\t10\n"), "a.p50_ns\t10\n");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        stdout(&out).contains("b.p50_ns was not measured"),
        "{out:?}"
    );
}

/// The committed baseline parses and gates these metrics. Its values are not
/// repeated here, so a new baseline needs no change to this test.
#[test]
fn the_committed_perf_baseline_gates_the_benchmarks() {
    let baseline = std::fs::read_to_string(root().join(".github/perf-baseline")).unwrap();
    let (out, _) = perf_gate(Some(&baseline), &baseline);
    assert!(out.status.success(), "{out:?}");
    for metric in [
        "fill_128p_4r.turn_p50_ns",
        "fill_128p_4r.fill_peer_p50_ns",
        "loopback_throughput.ns_per_mib",
    ] {
        assert!(baseline.contains(&format!("\n{metric}\t")), "{metric}");
    }
}

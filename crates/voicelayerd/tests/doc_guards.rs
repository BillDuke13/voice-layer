//! Documentation link integrity and stale-architecture guard tests.

use std::path::{Path, PathBuf};

use voicelayer_testkit::extract_html_hrefs;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repo root")
}

fn collect_html_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read docs dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "assets") {
                continue;
            }
            collect_html_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "html") {
            out.push(path);
        }
    }
}

#[test]
fn html_docs_have_no_broken_local_links() {
    let root = repo_root();
    let docs_dir = root.join("docs");
    let mut files = Vec::new();
    collect_html_files(&docs_dir, &mut files);
    assert!(
        !files.is_empty(),
        "expected standalone HTML files under docs/"
    );

    for html_path in files {
        let content = std::fs::read_to_string(&html_path).expect("read html");
        let parent = html_path.parent().expect("html parent");
        for href in extract_html_hrefs(&content) {
            if href.starts_with("http://")
                || href.starts_with("https://")
                || href.starts_with('#')
                || href.starts_with("mailto:")
            {
                continue;
            }
            let clean = href.split('#').next().unwrap_or(&href);
            if clean.is_empty() {
                continue;
            }
            let target = parent.join(clean);
            assert!(
                target.exists(),
                "broken link `{href}` in {} (resolved to {})",
                html_path.display(),
                target.display()
            );
        }
    }
}

#[test]
fn config_example_parses_and_validates() {
    let example = repo_root().join("config/config.toml.example");
    let cfg = voicelayer_core::VoiceLayerConfig::load_file_only(&example)
        .expect("config/config.toml.example must parse cleanly under deny_unknown_fields");
    cfg.validate()
        .expect("config/config.toml.example must pass VoiceLayerConfig::validate()");
}

#[test]
fn docs_and_manifests_contain_no_legacy_python_or_iced_references() {
    let root = repo_root();
    let mut targets = vec![
        root.join("README.md"),
        root.join("apps/desktop/README.md"),
        root.join("SECURITY.md"),
        root.join("CLAUDE.md"),
        root.join("openapi/voicelayerd.v1.yaml"),
        root.join("config/config.toml.example"),
        root.join("systemd/voicelayerd.env.example"),
        root.join("systemd/voicelayerd.service"),
        root.join("systemd/voicelayer-whisper-server.service"),
        root.join(".github/pull_request_template.md"),
        root.join(".github/ISSUE_TEMPLATE/bug_report.yml"),
        root.join(".github/ISSUE_TEMPLATE/feature_request.yml"),
    ];
    collect_html_files(&root.join("docs"), &mut targets);

    let forbidden = [
        "python/voicelayer_worker",
        "voicelayer-ui",
        "worker-protocol.html",
        "uv run",
        "iced GUI",
        "whisper-cli",
        "record-transcribe",
        "transcribe-rs",
        "0.2.x",
        "BillDuke13/voice-layer",
    ];

    for path in targets {
        let text = std::fs::read_to_string(&path).expect("read doc file");
        for needle in forbidden {
            assert!(
                !text.contains(needle),
                "stale legacy reference `{needle}` found in {}",
                path.display()
            );
        }
    }

    let agents_meta = std::fs::symlink_metadata(root.join("AGENTS.md")).expect("AGENTS.md exists");
    assert!(
        agents_meta.file_type().is_symlink(),
        "AGENTS.md must remain a symlink to CLAUDE.md"
    );
}

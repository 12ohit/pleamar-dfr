//! Bundled documentation and AI agent skill installation (`--install-skill`, `--docs`).
//!
//! Mirrors upstream `pleamar`'s self-updating skill pattern: `pleamar-dfr --install-skill`
//! writes `SKILL.md` for every detected coding agent without overwriting files it did
//! not create, and daemon startup quietly refreshes already-installed skills when
//! `pleamar-dfr` is updated.

use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../../../skill/SKILL.md");
const AUTHORING: &str = include_str!("../../../docs/authoring-plm.md");
const HARDWARE: &str = include_str!("../../../docs/hardware-setup.md");

const SKILL_MARKER: &str = "<!-- pleamar-dfr skill ";

const DOCS: &[(&str, &str, &str)] = &[
    (
        "skill",
        "how to write Touch Bar scenes well: what an AI agent reads first",
        SKILL,
    ),
    (
        "authoring",
        "Touch Bar .plm & Luau authoring guide (dimensions, OLED tokens, dfr_action, services)",
        AUTHORING,
    ),
    (
        "hardware",
        "hardware setup, recovery, OLED power options, simulator preview, and troubleshooting",
        HARDWARE,
    ),
];

const UPSTREAM_DOCS: &[(&str, &str)] = &[
    (
        "reference",
        "the .plm language: grammar, every element and property, rules, layers, gestures, services",
    ),
    ("guide", "from zero to a scene, six steps"),
    ("recipes", "whole .plm scenes that work"),
    ("logic", "what the .luau logic can and cannot do"),
    (
        "measuring",
        "measuring what a scene costs and how long animations last",
    ),
    (
        "limitations",
        "what does not work yet, and what was fixed when and how it was checked",
    ),
];

fn is_upstream_topic(topic: &str) -> bool {
    UPSTREAM_DOCS.iter().any(|(name, _)| *name == topic)
}

fn stamp() -> String {
    let h = SKILL.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |acc, b| {
        (acc ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{}+{:08x}", env!("CARGO_PKG_VERSION"), h as u32)
}

fn mark() -> String {
    format!("{SKILL_MARKER}{}.", stamp())
}

/// Prints bundled documentation for `topic`, or lists available topics when empty.
#[must_use]
pub fn docs(topic: &str) -> i32 {
    if let Some((_, _, text)) = DOCS.iter().find(|(name, _, _)| *name == topic) {
        let _ = std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes());
        return 0;
    }
    if is_upstream_topic(topic) {
        pleamar_dfr_render::print_upstream_docs(topic);
    }

    if !topic.is_empty() {
        eprintln!("unknown docs topic: {topic}");
    }
    for (name, summary, _) in DOCS {
        println!("  pleamar-dfr --docs {name:<12} {summary}");
    }
    for (name, summary) in UPSTREAM_DOCS {
        println!("  pleamar-dfr --docs {name:<12} {summary}");
    }
    i32::from(!topic.is_empty())
}

fn places_in(home: &Path, config: &Path) -> Vec<(&'static str, PathBuf)> {
    [
        ("Claude Code", home.join(".claude"), "skills"),
        ("Codex", home.join(".codex"), "skills"),
        ("OpenCode", config.join("opencode"), "skill"),
        ("Antigravity", home.join(".gemini").join("config"), "skills"),
    ]
    .into_iter()
    .filter(|(_, root, _)| root.is_dir())
    .map(|(agent, root, sub)| (agent, root.join(sub).join("pleamar-dfr")))
    .collect()
}

fn places() -> Vec<(&'static str, PathBuf)> {
    let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return Vec::new();
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    places_in(&home, &config)
}

fn install_in(places: &[(&str, PathBuf)], loud: bool) -> i32 {
    let rendered = SKILL.replace("{VERSION}", &stamp());
    if places.is_empty() {
        if loud {
            println!("skill · no agent found (Claude Code, Codex, OpenCode, Antigravity)");
        }
        return 0;
    }

    let current_mark = mark();
    let mut exit_code = 0;
    for (agent, dir) in places {
        let file = dir.join("SKILL.md");
        let before = std::fs::read_to_string(&file).ok();
        match &before {
            Some(text) if !text.contains(SKILL_MARKER) => {
                if loud {
                    println!(
                        "skill · {agent}: {} is someone else's: left as it is",
                        file.display()
                    );
                }
                continue;
            }
            Some(text) if text.contains(&current_mark) && !loud => continue,
            _ => {}
        }

        let written = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&file, &rendered));
        match written {
            Ok(()) if loud || before.is_some() => {
                println!("skill · {agent}: {}", file.display());
            }
            Ok(()) => {}
            Err(err) => {
                eprintln!("skill · {agent}: {}: {err}", file.display());
                exit_code = 1;
            }
        }
    }
    exit_code
}

/// Installs the `pleamar-dfr` skill for every detected coding agent on this machine.
///
/// Never overwrites a `SKILL.md` that was not created by `pleamar-dfr`.
#[must_use]
pub fn install(loud: bool) -> i32 {
    install_in(&places(), loud)
}

fn refresh_in(places: &[(&str, PathBuf)]) {
    let current_mark = mark();
    for (_, dir) in places {
        let file = dir.join("SKILL.md");
        if let Ok(text) = std::fs::read_to_string(&file)
            && text.contains(SKILL_MARKER)
            && !text.contains(&current_mark)
        {
            let _ = install_in(places, false);
            return;
        }
    }
}

/// Quietly updates already-installed `pleamar-dfr` skills in the background if the
/// running version differs from what is on disk.
pub fn refresh_quietly() {
    let detected = places();
    if detected.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("dfr-skill-refresh".into())
        .spawn(move || {
            refresh_in(&detected);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pleamar-dfr-skill-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp root");
        dir
    }

    #[test]
    fn places_detects_existing_agent_roots_only() {
        let root = temp_root("places");
        let home = root.join("home");
        let config = root.join("xdg");
        std::fs::create_dir_all(home.join(".claude")).expect("claude");
        std::fs::create_dir_all(config.join("opencode")).expect("opencode");

        let detected = places_in(&home, &config);
        let names: Vec<&str> = detected.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, vec!["Claude Code", "OpenCode"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_writes_stamped_skill_and_preserves_custom_files() {
        let root = temp_root("install");
        let claude_skill_dir = root.join("claude/skills/pleamar-dfr");
        let custom_dir = root.join("codex/skills/pleamar-dfr");
        std::fs::create_dir_all(&custom_dir).expect("custom dir");
        std::fs::write(custom_dir.join("SKILL.md"), "# my custom skill\n").expect("write custom");

        let targets = vec![
            ("Claude Code", claude_skill_dir.clone()),
            ("Codex", custom_dir.clone()),
        ];
        assert_eq!(install_in(&targets, false), 0);

        let installed =
            std::fs::read_to_string(claude_skill_dir.join("SKILL.md")).expect("read installed");
        assert!(installed.contains(&mark()));
        assert!(!installed.contains("{VERSION}"));

        let custom = std::fs::read_to_string(custom_dir.join("SKILL.md")).expect("read custom");
        assert_eq!(custom, "# my custom skill\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_updates_outdated_managed_skill() {
        let root = temp_root("refresh");
        let skill_dir = root.join("antigravity/skills/pleamar-dfr");
        std::fs::create_dir_all(&skill_dir).expect("skill dir");
        let skill_file = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_file,
            "<!-- pleamar-dfr skill 0.0.0+00000000. -->\nold",
        )
        .expect("write stale");

        let targets = vec![("Antigravity", skill_dir)];
        refresh_in(&targets);

        let updated = std::fs::read_to_string(&skill_file).expect("read updated");
        assert!(updated.contains(&mark()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn upstream_doc_topics_are_recognized() {
        assert!(is_upstream_topic("reference"));
        assert!(is_upstream_topic("logic"));
        assert!(!is_upstream_topic("skill"));
        assert!(!is_upstream_topic("unknown"));
    }
}

//! Optional coding-agent skill (`bird skill install`).
//!
//! Bird embeds `skills/bird/SKILL.md` so users can opt in to installing it
//! globally without extra tools: Bird writes `~/.bird/skill/SKILL.md` and
//! links `~/.agents/skills/bird` (plus `~/.claude/skills/bird` when `~/.claude`
//! already exists) to it. Existing non-Bird directories or symlinks are left
//! alone, and `bird self-update` refreshes `~/.bird/skill/SKILL.md` only if
//! the user has already installed it.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::paths::{paths, user_home};
use crate::ui;

pub const SKILL_MD: &str = include_str!("../skills/bird/SKILL.md");

const SKILL_FILE: &str = "SKILL.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Bird,
    Missing,
    Other,
}

fn link_state_of(link: &Path, target: &Path) -> Link {
    match std::fs::read_link(link) {
        Ok(to) if to == target => Link::Bird,
        _ if std::fs::symlink_metadata(link).is_err() => Link::Missing,
        _ => Link::Other,
    }
}

fn ensure_link(link: &Path, target: &Path) -> Result<Link> {
    let state = link_state_of(link, target);
    if state != Link::Missing {
        return Ok(state);
    }
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    std::os::unix::fs::symlink(target, link)
        .with_context(|| format!("could not link {} to {}", link.display(), target.display()))?;
    Ok(Link::Bird)
}

fn remove_link_if_bird(link: &Path, target: &Path) -> Result<bool> {
    if link_state_of(link, target) != Link::Bird {
        return Ok(false);
    }
    std::fs::remove_file(link)
        .with_context(|| format!("could not remove {}", link.display()))?;
    Ok(true)
}

/// Standard agent skill destinations for `home`. The first is always used;
/// optional ones are only linked when their parent tool directory already
/// exists in `home`.
struct Target {
    link: PathBuf,
    only_if_exists: Option<PathBuf>,
}

fn default_targets(home: &Path) -> Vec<Target> {
    vec![
        Target {
            link: home.join(".agents/skills/bird"),
            only_if_exists: None,
        },
        Target {
            link: home.join(".claude/skills/bird"),
            only_if_exists: Some(home.join(".claude")),
        },
    ]
}

fn write_skill_file(dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("could not create {}", dir.display()))?;
    let file = dir.join(SKILL_FILE);
    // Write next to the destination and rename so readers never see a partial file.
    let tmp = dir.join(format!(".{SKILL_FILE}.tmp.{}", std::process::id()));
    std::fs::write(&tmp, SKILL_MD)
        .with_context(|| format!("could not write {}", tmp.display()))?;
    std::fs::rename(&tmp, &file)
        .with_context(|| format!("could not install {}", file.display()))?;
    Ok(file)
}

pub fn print() {
    print!("{SKILL_MD}");
}

pub fn install(dir: Option<PathBuf>) -> Result<()> {
    if let Some(custom) = dir {
        let file = write_skill_file(&custom.join("bird"))?;
        ui::ok(format!("installed skill at {}", file.display()));
        return Ok(());
    }
    install_in(&paths().skill_dir(), &user_home())
}

fn install_in(skill_dir: &Path, home: &Path) -> Result<()> {
    let file = write_skill_file(skill_dir)?;
    ui::ok(format!("wrote {}", file.display()));

    let mut linked_any = false;
    for target in default_targets(home) {
        if let Some(req) = &target.only_if_exists
            && !req.exists()
        {
            continue;
        }
        match ensure_link(&target.link, skill_dir)? {
            Link::Bird => {
                ui::ok(format!("linked {}", target.link.display()));
                linked_any = true;
            }
            Link::Other => {
                ui::warn(format!(
                    "{} already exists and is not managed by Bird (left alone)",
                    target.link.display()
                ));
            }
            Link::Missing => {}
        }
    }
    if !linked_any {
        ui::warn(
            "no agent skill directory was linked; remove the existing entry or pass `--dir PATH`",
        );
    }
    Ok(())
}

pub fn remove(dir: Option<PathBuf>) -> Result<()> {
    if let Some(custom) = dir {
        let skill_dir = custom.join("bird");
        let file = skill_dir.join(SKILL_FILE);
        match std::fs::remove_file(&file) {
            Ok(()) => {
                let _ = std::fs::remove_dir(&skill_dir);
                ui::ok(format!("removed {}", file.display()));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                ui::warn(format!("no skill found at {}", file.display()));
            }
            Err(e) => return Err(e).with_context(|| format!("could not remove {}", file.display())),
        }
        return Ok(());
    }
    remove_in(&paths().skill_dir(), &user_home())
}

fn remove_in(skill_dir: &Path, home: &Path) -> Result<()> {
    let mut removed_any = false;
    for path in remove_links_in(skill_dir, home)? {
        ui::ok(format!("removed {}", path.display()));
        removed_any = true;
    }
    match std::fs::remove_dir_all(skill_dir) {
        Ok(()) => {
            ui::ok(format!("removed {}", skill_dir.display()));
            removed_any = true;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e).with_context(|| format!("could not remove {}", skill_dir.display()));
        }
    }
    if !removed_any {
        ui::warn("Bird's skill is not installed");
    }
    Ok(())
}

/// Removes symlinks pointing to `~/.bird/skill`. Used by `bird uninstall`.
pub fn remove_links() -> Result<Vec<PathBuf>> {
    remove_links_in(&paths().skill_dir(), &user_home())
}

fn remove_links_in(skill_dir: &Path, home: &Path) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    for target in default_targets(home) {
        if remove_link_if_bird(&target.link, skill_dir)? {
            removed.push(target.link);
        }
    }
    Ok(removed)
}

/// Updates `~/.bird/skill/SKILL.md` only if the user has already opted in.
pub fn refresh_if_installed() -> Result<bool> {
    refresh_if_installed_in(&paths().skill_dir())
}

fn refresh_if_installed_in(skill_dir: &Path) -> Result<bool> {
    let file = skill_dir.join(SKILL_FILE);
    let existing = match std::fs::read_to_string(&file) {
        Ok(content) => content,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", file.display())),
    };
    if existing == SKILL_MD {
        return Ok(false);
    }
    write_skill_file(skill_dir)?;
    Ok(true)
}

pub fn status() -> Result<()> {
    status_in(&paths().skill_dir(), &user_home())
}

fn status_in(skill_dir: &Path, home: &Path) -> Result<()> {
    let file = skill_dir.join(SKILL_FILE);
    match std::fs::read_to_string(&file) {
        Ok(content) if content == SKILL_MD => {
            ui::ok(format!("installed ({})", file.display()));
        }
        Ok(_) => {
            ui::warn(format!(
                "installed ({}), out of date — run `bird skill install` to update",
                file.display()
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            println!("Bird's coding-agent skill is not installed.");
            println!(
                "Run {} to install it.",
                ui::bold("bird skill install")
            );
        }
        Err(e) => return Err(e).with_context(|| format!("could not read {}", file.display())),
    }

    for target in default_targets(home) {
        match link_state_of(&target.link, skill_dir) {
            Link::Bird => ui::ok(format!("linked at {}", target.link.display())),
            Link::Other => ui::warn(format!(
                "{} exists (not managed by Bird)",
                target.link.display()
            )),
            Link::Missing => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bird-skill-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn install_writes_skill_and_links_agents_dir() {
        let root = temp_root("install");
        let bird_skill = root.join("bird/skill");
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();

        install_in(&bird_skill, &home).unwrap();

        assert_eq!(
            std::fs::read_to_string(bird_skill.join("SKILL.md")).unwrap(),
            SKILL_MD
        );
        assert_eq!(
            std::fs::read_link(home.join(".agents/skills/bird")).unwrap(),
            bird_skill
        );
        // ~/.claude did not exist, so Bird must not create it.
        assert!(!home.join(".claude").exists());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn install_also_links_claude_when_present() {
        let root = temp_root("claude");
        let bird_skill = root.join("bird/skill");
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();

        install_in(&bird_skill, &home).unwrap();

        assert_eq!(
            std::fs::read_link(home.join(".agents/skills/bird")).unwrap(),
            bird_skill
        );
        assert_eq!(
            std::fs::read_link(home.join(".claude/skills/bird")).unwrap(),
            bird_skill
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn existing_non_bird_skill_is_left_alone_on_install_and_remove() {
        let root = temp_root("other");
        let bird_skill = root.join("bird/skill");
        let home = root.join("home");
        let custom = home.join(".agents/skills/bird");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(custom.join("SKILL.md"), "custom").unwrap();

        install_in(&bird_skill, &home).unwrap();
        assert_eq!(
            std::fs::read_to_string(custom.join("SKILL.md")).unwrap(),
            "custom"
        );

        remove_in(&bird_skill, &home).unwrap();
        // Custom skill must survive Bird's removal.
        assert_eq!(
            std::fs::read_to_string(custom.join("SKILL.md")).unwrap(),
            "custom"
        );
        assert!(!bird_skill.exists());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn remove_cleans_up_bird_links_and_skill_dir() {
        let root = temp_root("remove");
        let bird_skill = root.join("bird/skill");
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();

        install_in(&bird_skill, &home).unwrap();
        remove_in(&bird_skill, &home).unwrap();

        assert!(!bird_skill.exists());
        assert!(std::fs::symlink_metadata(home.join(".agents/skills/bird")).is_err());
        assert!(std::fs::symlink_metadata(home.join(".claude/skills/bird")).is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn refresh_only_updates_when_already_installed() {
        let root = temp_root("refresh");
        let bird_skill = root.join("bird/skill");

        // Not installed: must stay uninstalled.
        assert!(!refresh_if_installed_in(&bird_skill).unwrap());
        assert!(!bird_skill.exists());

        // Installed with stale content: refreshed.
        std::fs::create_dir_all(&bird_skill).unwrap();
        std::fs::write(bird_skill.join("SKILL.md"), "old").unwrap();
        assert!(refresh_if_installed_in(&bird_skill).unwrap());
        assert_eq!(
            std::fs::read_to_string(bird_skill.join("SKILL.md")).unwrap(),
            SKILL_MD
        );

        // Already current: no-op.
        assert!(!refresh_if_installed_in(&bird_skill).unwrap());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn custom_dir_install_and_remove_uses_plain_file() {
        let root = temp_root("custom-dir");
        let target_dir = root.join("project/.agents/skills");

        install(Some(target_dir.clone())).unwrap();
        let file = target_dir.join("bird/SKILL.md");
        assert!(std::fs::symlink_metadata(target_dir.join("bird"))
            .unwrap()
            .file_type()
            .is_dir());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), SKILL_MD);

        remove(Some(target_dir.clone())).unwrap();
        assert!(!file.exists());
        assert!(!target_dir.join("bird").exists());

        std::fs::remove_dir_all(&root).unwrap();
    }
}

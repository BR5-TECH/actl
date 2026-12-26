use actl_core::{Error, Result};

use crate::args::{SkillAction, SkillArgs};
use crate::output;

/// The files of the skill. They are a part of the program, so the skill always
/// describes this version.
const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../../../skills/actl/SKILL.md")),
    ("references/scenarios.md", include_str!("../../../../skills/actl/references/scenarios.md")),
    ("references/mock.md", include_str!("../../../../skills/actl/references/mock.md")),
    ("references/acp.md", include_str!("../../../../skills/actl/references/acp.md")),
    ("references/a2a.md", include_str!("../../../../skills/actl/references/a2a.md")),
    ("references/agui.md", include_str!("../../../../skills/actl/references/agui.md")),
];

pub fn run(args: &SkillArgs) -> Result<u8> {
    match &args.action {
        SkillAction::Print { reference: None } => output::print(FILES[0].1),
        SkillAction::Print { reference: Some(name) } => {
            let path = format!("references/{name}.md");
            let found = FILES.iter().find(|(file, _)| *file == path).ok_or_else(|| {
                let known: Vec<&str> = FILES
                    .iter()
                    .filter_map(|(file, _)| file.strip_prefix("references/")?.strip_suffix(".md"))
                    .collect();
                Error::usage("no_reference", format!("the skill has no reference `{name}`"))
                    .hint(format!("Known references: {}.", known.join(", ")))
            })?;
            output::print(found.1);
        }
        SkillAction::Install { dir } => {
            let root = dir.join("actl");
            let failed = |e: std::io::Error| {
                Error::usage("cannot_install", format!("cannot write {}: {e}", root.display()))
            };
            for (file, text) in FILES {
                let path = root.join(file);
                std::fs::create_dir_all(path.parent().unwrap_or(&root)).map_err(failed)?;
                std::fs::write(&path, text).map_err(failed)?;
            }
            output::line(&format!("installed {}", root.display()));
        }
    }
    Ok(0)
}

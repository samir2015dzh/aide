//! `completion`: the shells' scripts, as cobra makes them for `aide` and
//! `aided`. The scripts ask the program what a word completes to
//! (`cobra::complete`).

use crate::cobra::{Args, Cmd};
use crate::commands::COMMANDS;

/// The script for shell (any other than the first three is PowerShell).
pub(crate) fn script(program: &str, shell: &str, descriptions: bool) -> String {
    let script = match shell {
        "bash" => include_str!("completion/aide.bash"),
        "zsh" => include_str!("completion/aide.zsh"),
        "fish" => include_str!("completion/aide.fish"),
        _ => include_str!("completion/aide.ps1"),
    };
    let script = if descriptions { script.into() } else { script.replacen(" __complete ", " __completeNoDesc ", 1) };
    if program == "aide" {
        return script;
    }
    // The title line's name is padded to 36.
    let title = |l: &str| l.replacen(&format!("{:<36}", "aide"), &format!("{program:<36}"), 1);
    script
        .lines()
        .map(|l| if l.ends_with("-*- shell-script -*-") { title(l) } else { named(l, program) } + "\n")
        .collect()
}

/// s, written for aide, for program.
fn named(s: &str, program: &str) -> String {
    s.replace("aide", program).replace("AIDE_", &format!("{}_", program.to_uppercase()))
}

/// The `completion` command of a program that is not `aide`, for its root.
pub fn command(program: &'static str) -> Cmd {
    let of = |s: &'static str| -> &'static str { named(s, program).leak() };
    let mut group = None;
    for d in COMMANDS.iter().filter(|d| d.path[0] == "completion") {
        let mut c = crate::flags::command(d);
        c.long = of(c.long);
        match (d.path, &mut group) {
            ([_, shell], Some(g)) => {
                let shell = *shell;
                let c = c.args(Args::None).run(move |ctx| {
                    print!("{}", script(program, shell, !ctx.bool("no-descriptions")));
                    Ok(())
                });
                let g: &mut Cmd = g;
                g.subs.push(c);
            }
            _ => group = Some(c),
        }
    }
    group.expect("COMMANDS has completion")
}

#[cfg(test)]
mod tests {
    use super::script;

    /// Another program's scripts name it wherever aide's name aide.
    #[test]
    fn scripts_of_another_program() {
        for shell in ["bash", "zsh", "fish", "powershell"] {
            let (ours, theirs) = (script("aide", shell, true), script("aided", shell, true));
            assert_eq!(theirs.lines().count(), ours.lines().count(), "{shell}");
            assert_eq!(theirs.matches("aided").count(), ours.matches("aide").count(), "{shell}");
            assert_eq!(theirs.matches("AIDED_").count(), ours.matches("AIDE_").count(), "{shell}");
            assert!(script("aided", shell, false).contains(" __completeNoDesc "), "{shell}");
            let title = |s: &str| s.lines().find(|l| l.contains("shell-script")).unwrap().len();
            assert_eq!(title(&theirs), title(&ours), "{shell}: the title line's width");
        }
        assert!(script("aided", "zsh", true).starts_with("#compdef aided\n"));
    }
}

//! **A command's words, every one accounted for.**
//!
//! A command that reads its flags by scanning the line (`args().any(..)`, [`flag_value`]) never
//! notices a word nobody asked about: `swish-check riscv64` finds no `--arch`, takes the default
//! legs and boots aarch64 first, and a green verdict then reads as riscv64's. So a command declares
//! the flags it reads, and [`Words::read`] refuses any word that is not one of them, a valued flag
//! with no value, and a single-valued flag given twice. An architecture is parsed into [`Arch`],
//! so a name that is not one is refused where it is read.
//!
//! [`flag_value`]: crate::host::flag_value
//!
//! Name: provisional (module, `Arch`, `Flag`, `Words`), minted 2026-11-30 (UTC) by
//! lane/swish-check-arch.

use crate::suite::ArchLegs;

/// An architecture nife boots.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/swish-check-arch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arch {
    Aarch64,
    Riscv64,
    X86_64,
}

impl Arch {
    /// The architecture `name` spells, or an error naming the word and the three that are.
    pub(crate) fn parse(name: &str) -> Result<Arch, String> {
        match name {
            "aarch64" => Ok(Arch::Aarch64),
            "riscv64" => Ok(Arch::Riscv64),
            "x86_64" => Ok(Arch::X86_64),
            other => Err(format!(
                "{other:?} is not an architecture (aarch64, riscv64 or x86_64)"
            )),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Arch::Aarch64 => "aarch64",
            Arch::Riscv64 => "riscv64",
            Arch::X86_64 => "x86_64",
        }
    }

    /// The one leg this architecture is.
    pub(crate) fn legs(self) -> ArchLegs {
        match self {
            Arch::Aarch64 => ArchLegs::AARCH64,
            Arch::Riscv64 => ArchLegs::RISCV64,
            Arch::X86_64 => ArchLegs::X86_64,
        }
    }
}

/// One flag a command reads.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/swish-check-arch.
#[derive(Clone, Copy)]
pub(crate) enum Flag {
    /// Present or absent: `--release`.
    Switch(&'static str),
    /// Takes one value, as `--arch riscv64` or `--arch=riscv64`, at most once.
    Value(&'static str),
    /// Takes a value and may repeat: `bench --why`.
    Values(&'static str),
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Flag::Switch(n) | Flag::Value(n) | Flag::Values(n) => n,
        }
    }
}

/// The words after the subcommand, sorted onto the flags the command declared.
///
/// Name: provisional, minted 2026-11-30 (UTC) by lane/swish-check-arch.
#[derive(Debug, Default)]
pub(crate) struct Words {
    switches: Vec<&'static str>,
    values: Vec<(&'static str, String)>,
}

impl Words {
    /// This process's words after `cargo xtask <command>`, or an error that starts with `command`.
    pub(crate) fn of_this_run(command: &str, flags: &[Flag]) -> Result<Words, String> {
        Words::read(command, std::env::args().skip(2), flags).map_err(|e| format!("{command}: {e}"))
    }

    /// Sort `words` onto `flags`. A pure function over the words, so the refusals are host-tested.
    pub(crate) fn read(
        command: &str,
        words: impl IntoIterator<Item = String>,
        flags: &[Flag],
    ) -> Result<Words, String> {
        let mut out = Words::default();
        let mut words = words.into_iter();
        while let Some(word) = words.next() {
            let (name, inline) = match word.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
                _ => (word.as_str(), None),
            };
            let Some(&flag) = flags.iter().find(|f| f.name() == name) else {
                return Err(unread(command, &word, flags));
            };
            match flag {
                Flag::Switch(n) if inline.is_none() => out.switches.push(n),
                Flag::Switch(n) => return Err(format!("{n} takes no value")),
                Flag::Value(n) | Flag::Values(n) => {
                    let Some(value) = inline.or_else(|| words.next()) else {
                        return Err(format!("{n} needs a value"));
                    };
                    if matches!(flag, Flag::Value(_)) && out.value(n).is_some() {
                        return Err(format!("{n} given twice"));
                    }
                    out.values.push((n, value));
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn has(&self, switch: &str) -> bool {
        self.switches.contains(&switch)
    }

    pub(crate) fn value(&self, flag: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(n, _)| *n == flag)
            .map(|(_, v)| v.as_str())
    }

    /// `--arch`, parsed: `None` when it was not given.
    pub(crate) fn arch(&self) -> Result<Option<Arch>, String> {
        self.value("--arch").map(Arch::parse).transpose()
    }
}

/// The refusal for a word no declared flag reads, with the `--arch` spelling when the word is an
/// architecture the command would have taken that way.
fn unread(command: &str, word: &str, flags: &[Flag]) -> String {
    let names: Vec<&str> = flags.iter().map(|f| f.name()).collect();
    let hint = if Arch::parse(word).is_ok() && names.contains(&"--arch") {
        format!("; to run one architecture, write `cargo xtask {command} --arch {word}`")
    } else {
        String::new()
    };
    let reads = if names.is_empty() {
        String::new()
    } else {
        format!(" (it reads {})", names.join(", "))
    };
    format!("{word:?} is not an argument it reads{reads}{hint}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAGS: &[Flag] = &[
        Flag::Value("--arch"),
        Flag::Switch("--release"),
        Flag::Values("--why"),
    ];

    fn read(words: &[&str]) -> Result<Words, String> {
        Words::read("swish-check", words.iter().map(|w| w.to_string()), FLAGS)
    }

    /// An architecture given as a bare word stops the command rather than falling through to the
    /// default legs, which boot aarch64 first.
    #[test]
    fn a_bare_architecture_is_refused_with_the_flag_spelling() {
        let refusal = read(&["riscv64"]).unwrap_err();
        assert!(refusal.contains("--arch riscv64"), "{refusal}");
    }

    /// `flag_value` took the first of two; a second `--arch` silently lost.
    #[test]
    fn a_single_valued_flag_given_twice_is_refused() {
        assert!(read(&["--arch", "aarch64", "--arch=riscv64"]).is_err());
        let why = read(&["--why", "a", "--why=b"]).unwrap();
        assert_eq!(why.values.len(), 2);
    }

    /// A command that reads no flags still refuses a word, so `script/console --hvf` cannot
    /// silently boot under TCG.
    #[test]
    fn a_command_with_no_flags_refuses_any_word() {
        let refusal = Words::read("run", ["--hvf".to_string()], &[]).unwrap_err();
        assert_eq!(refusal, "\"--hvf\" is not an argument it reads");
    }
}

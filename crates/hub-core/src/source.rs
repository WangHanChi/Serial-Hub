//! Source tags of written data (spec §7: `[USER]`, `[TERM]`, `[SYS]`).

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// The local user's input in the GUI.
    User,
    /// Automatic replies of the terminal core (such as the cursor position for `ESC[6n`), D8.
    Term,
    /// Sent by the program itself (for example Ctrl+C during a DFU flow).
    Sys,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::User => f.write_str("USER"),
            Source::Term => f.write_str("TERM"),
            Source::Sys => f.write_str("SYS"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_match_spec() {
        assert_eq!(Source::User.to_string(), "USER");
        assert_eq!(Source::Term.to_string(), "TERM");
        assert_eq!(Source::Sys.to_string(), "SYS");
    }
}

//! Static package and schema metadata for `git-symphony`.

/// Canonical CLI program name.
pub const PROGRAM_NAME: &str = "git-symphony";

/// Workspace crate version string.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Concert state schema version supported by this crate.
pub const SCHEMA_VERSION: u32 = 2;

/// Formats the canonical `--version` output banner.
///
/// # Examples
///
/// ```
/// use symphony_core::metadata::{PROGRAM_NAME, VERSION, version_banner};
///
/// assert_eq!(version_banner(), format!("{PROGRAM_NAME} {VERSION}"));
/// ```
pub fn version_banner() -> String {
    format!("{PROGRAM_NAME} {VERSION}")
}

#[cfg(test)]
mod tests {
    use super::{PROGRAM_NAME, SCHEMA_VERSION, VERSION, version_banner};

    #[test]
    fn version_banner_matches_program_name_and_crate_version() {
        // Oracle: bin/git-symphony --version prints "git-symphony <SYMPHONY_VERSION>"
        assert_eq!(version_banner(), format!("{PROGRAM_NAME} {VERSION}"));
        assert_eq!(SCHEMA_VERSION, 2);
    }
}

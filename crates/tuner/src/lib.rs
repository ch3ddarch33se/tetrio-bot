//! SPSA self-play tuner for the bot's evaluation weights (NOTES.md §4; method and results in TUNING.md).
//! The `tune` binary is `tune::run`.

pub mod games;
pub mod report;
pub mod spsa;
pub mod state;
pub mod tune;

/// A unit test's directory in the system's temporary folder; it goes with the test, passed or failed.
#[cfg(test)]
struct TempDir(std::path::PathBuf);

#[cfg(test)]
impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("tb-tuner-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

#[cfg(test)]
impl std::ops::Deref for TempDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

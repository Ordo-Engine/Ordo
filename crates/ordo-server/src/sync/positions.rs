//! How far this engine has followed the sync stream, per rule and per tenant.
//!
//! JetStream delivers at least once, and not always in order: a message that was not
//! acknowledged comes back after newer ones, and a new consumer replays the whole
//! stream. The stream sequence says which of two messages is newer; a ruleset's
//! version does not. The positions are kept next to the rules, so that a restart does
//! not forget them.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// No rule file extension, so neither the loader nor the file watcher picks it up.
const FILE_NAME: &str = ".nats-sync-positions";

/// The last message handled for one key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub sequence: u64,
    /// The release that sent the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    /// Applied, but the release has not been told yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub feedback_due: bool,
}

/// The stream the sequences belong to.
#[derive(Debug, Clone, Default)]
pub struct StreamState {
    /// Tells a stream from one created later under the same name.
    pub id: String,
    pub first_sequence: u64,
    pub last_sequence: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    stream: String,
    positions: BTreeMap<String, Position>,
}

#[derive(Debug)]
pub struct SyncPositions {
    /// `None` when rules are only kept in memory: the positions then live as long as they do.
    path: Option<PathBuf>,
    saved: Saved,
}

impl SyncPositions {
    /// Load the positions kept in `dir`, as far as they still apply to `stream`.
    pub fn open(dir: Option<&Path>, stream: &StreamState) -> Self {
        let path = dir.map(|dir| dir.join(FILE_NAME));
        let mut saved = path.as_deref().map(load).unwrap_or_default();

        // A recreated or restored stream counts from an earlier number again. Old
        // positions would make its messages look handled already.
        let ahead = saved
            .positions
            .values()
            .any(|p| p.sequence > stream.last_sequence);
        if !saved.positions.is_empty() && (saved.stream != stream.id || ahead) {
            info!("The sync stream was recreated; starting from its beginning");
            saved.positions.clear();
        }
        // What the stream no longer holds cannot be delivered again.
        saved
            .positions
            .retain(|_, p| p.sequence >= stream.first_sequence);
        saved.stream = stream.id.clone();

        Self { path, saved }
    }

    pub fn get(&self, key: &str) -> Option<&Position> {
        self.saved.positions.get(key)
    }

    /// The sequence of the last message handled for `key`, 0 if there was none.
    pub fn sequence(&self, key: &str) -> u64 {
        self.get(key).map_or(0, |p| p.sequence)
    }

    /// Move the positions of `keys` forward to `position`.
    pub fn advance(&mut self, keys: &[&str], position: Position) {
        for key in keys {
            if self.sequence(key) <= position.sequence {
                self.saved
                    .positions
                    .insert(key.to_string(), position.clone());
            }
        }
        if let Err(e) = self.save() {
            // They still count until the next restart.
            warn!("Failed to save the sync positions: {}", e);
        }
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let content = serde_json::to_vec(&self.saved).map_err(io::Error::other)?;
        let temp = path.with_extension("tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(&content)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    }
}

fn load(path: &Path) -> Saved {
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                warn!("Failed to read the sync positions at {:?}: {}", path, e);
            }
            return Saved::default();
        }
    };
    serde_json::from_slice(&content).unwrap_or_else(|e| {
        warn!("Ignoring unreadable sync positions at {:?}: {}", path, e);
        Saved::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn stream(id: &str, first_sequence: u64, last_sequence: u64) -> StreamState {
        StreamState {
            id: id.into(),
            first_sequence,
            last_sequence,
        }
    }

    fn at(sequence: u64) -> Position {
        Position {
            sequence,
            execution_id: None,
            feedback_due: false,
        }
    }

    #[test]
    fn positions_survive_a_restart_and_only_move_forward() {
        let dir = TempDir::new().unwrap();
        let mut positions = SyncPositions::open(Some(dir.path()), &stream("s", 1, 9));
        positions.advance(&["a", "b"], at(7));
        positions.advance(&["a"], at(5));

        let positions = SyncPositions::open(Some(dir.path()), &stream("s", 1, 9));
        assert_eq!(positions.sequence("a"), 7);
        assert_eq!(positions.sequence("b"), 7);
        assert_eq!(positions.sequence("c"), 0);
    }

    #[test]
    fn positions_of_another_stream_are_dropped() {
        let dir = TempDir::new().unwrap();
        SyncPositions::open(Some(dir.path()), &stream("s", 1, 9)).advance(&["a"], at(7));

        let recreated = SyncPositions::open(Some(dir.path()), &stream("t", 1, 9));
        assert_eq!(recreated.sequence("a"), 0);
        let restored = SyncPositions::open(Some(dir.path()), &stream("s", 1, 3));
        assert_eq!(restored.sequence("a"), 0);
    }

    #[test]
    fn positions_the_stream_no_longer_holds_are_dropped() {
        let dir = TempDir::new().unwrap();
        let mut positions = SyncPositions::open(Some(dir.path()), &stream("s", 1, 9));
        positions.advance(&["old"], at(3));
        positions.advance(&["new"], at(8));

        let positions = SyncPositions::open(Some(dir.path()), &stream("s", 5, 9));
        assert_eq!(positions.sequence("old"), 0);
        assert_eq!(positions.sequence("new"), 8);
    }

    #[test]
    fn an_unreadable_file_is_ignored() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(FILE_NAME), "{").unwrap();
        let positions = SyncPositions::open(Some(dir.path()), &stream("s", 1, 9));
        assert_eq!(positions.sequence("a"), 0);
    }
}

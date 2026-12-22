use std::path::Path;

use crate::model::EpisodeState;
use crate::util;

impl EpisodeState {
    /// Load state from disk; a missing or corrupt file yields a fresh state.
    pub fn load_or_new(path: &Path, episode: u32, language: &str) -> Self {
        let mut state: EpisodeState = match util::read_json(path) {
            Ok(s) => s,
            Err(_) => EpisodeState::new(episode, language),
        };
        if state.episode != episode {
            state.episode = episode;
        }
        // Make sure every known step exists even if the file came from an older build.
        for step in crate::model::StepId::ALL {
            state.steps.entry(step).or_default();
        }
        state.normalize();
        state
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        util::write_json(path, self)
    }
}

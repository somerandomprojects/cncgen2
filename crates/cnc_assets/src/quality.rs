//! The game's graphics quality presets (`Scripts/UserOptions`), as far as they change what is
//! drawn here: the AO technique, the FXAA preset and the terrain scatter density.

/// A quality preset, low to ultra. `CNC_QUALITY` (`low`, `medium`, `high`, `ultra`) picks one; the
/// default is high.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Low,
    Medium,
    High,
    Ultra,
}

impl Quality {
    pub fn from_env() -> Quality {
        match std::env::var("CNC_QUALITY").as_deref() {
            Ok("low") => Quality::Low,
            Ok("medium") => Quality::Medium,
            Ok("ultra") => Quality::Ultra,
            _ => Quality::High,
        }
    }

    /// Position in per-preset tables such as a scatter mesh's densities.
    pub fn index(self) -> usize {
        self as usize
    }
}

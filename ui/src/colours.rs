use super::*;

pub const NAMES: [&str; 5] = ["Background", "Text", "Accent", "Code", "Links"];
const DEFAULTS: [u32; 5] = [BG, FG, ACCENT, chat::CODE, chat::LINK];

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Colours(pub [u32; 5]);
impl Default for Colours {
    fn default() -> Self {
        Self(DEFAULTS)
    }
}
impl Global for Colours {}

impl Colours {
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }
    pub fn accent(self) -> u32 {
        self.0[2]
    }
    pub fn paint(self, runs: &mut [TextRun]) {
        if self.0 == DEFAULTS {
            return;
        }
        for run in runs {
            if let Some(i) = DEFAULTS.iter().position(|&n| run.color == rgb(n).into()) {
                run.color = rgb(self.0[i]).into();
            } else if run.color == rgb(0xf2f2f2).into() && self.0[1] != FG {
                run.color = rgb(self.0[1]).into();
            }
        }
    }
}
